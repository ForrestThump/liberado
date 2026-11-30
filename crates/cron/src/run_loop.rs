//! Cron heap loop: sleep until the next schedule fire, apply catch-up, emit events.

use liberado_common::{Event, UtcStamp};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use tokio::sync::mpsc::UnboundedSender;

use super::CronEventSource;
use super::build_event;
use super::catch_up;
use super::fire_at;

impl CronEventSource {
    /// Seed cursors on boot and immediately emit missed fires allowed by each schedule's
    /// catch-up policy (`Skip`, `OnceWithin`, or `All`). Returns `false` if the receiver closed.
    pub(super) fn run_boot_catch_up(&self, now: UtcStamp, tx: &UnboundedSender<Event>) -> bool {
        let Some(cu) = &self.catch_up else {
            return true;
        };
        for schedule in &self.schedules {
            let cursor = cu.store.ensure(&schedule.name, now);
            let policy = catch_up::effective_policy(&schedule.job, schedule.catch_up, cu.window);
            let fires = catch_up::plan_boot_catch_up(
                &schedule.parsed,
                schedule.zone.as_ref(),
                policy,
                cursor,
                now,
                cu.window,
                cu.max_per_boot,
            );
            for fire in fires {
                if catch_up::floor_blocks(&cu.floor, &schedule.name, fire) {
                    continue;
                }
                tracing::info!(
                    schedule = %schedule.name,
                    fire_at = %fire,
                    catch_up = true,
                    "cron schedule catch-up fired"
                );
                if tx.send(build_event(schedule, fire, true)).is_err() {
                    return false;
                }
                catch_up::remember_floor(&cu.floor, &schedule.name, fire);
                cu.store.record(&schedule.name, fire);
            }
        }
        true
    }

    pub(super) async fn drive_heap(
        &self,
        mut heap: BinaryHeap<Reverse<(UtcStamp, usize)>>,
        tx: UnboundedSender<Event>,
    ) {
        loop {
            let Some(Reverse((fire_at, idx))) = heap.pop() else {
                tracing::warn!("cron: no schedule has any future occurrence; stopping");
                return;
            };

            let wait = std::time::Duration::try_from(fire_at - UtcStamp::now())
                .unwrap_or(std::time::Duration::ZERO);
            tokio::time::sleep(wait).await;

            if !self.fire_due_schedule(idx, fire_at, &tx, &mut heap).await {
                return;
            }
        }
    }

    async fn fire_due_schedule(
        &self,
        idx: usize,
        fire_at: UtcStamp,
        tx: &UnboundedSender<Event>,
        heap: &mut BinaryHeap<Reverse<(UtcStamp, usize)>>,
    ) -> bool {
        let schedule = &self.schedules[idx];
        let now = UtcStamp::now();
        let (emit_at, is_catch_up) = self.resolve_fire(schedule, fire_at, now);
        if self.should_skip_emit(schedule, emit_at) {
            if let Some(next) = fire_at::next_utc(&schedule.parsed, schedule.zone.as_ref(), now) {
                heap.push(Reverse((next, idx)));
            }
            return true;
        }
        tracing::info!(
            schedule = %schedule.name,
            fire_at = %emit_at,
            catch_up = is_catch_up,
            "cron schedule fired"
        );
        if tx
            .send(build_event(schedule, emit_at, is_catch_up))
            .is_err()
        {
            return false;
        }
        if let Some(cu) = &self.catch_up {
            catch_up::remember_floor(&cu.floor, &schedule.name, emit_at);
            cu.store.record(&schedule.name, emit_at);
        }

        if let Some(next) = fire_at::next_utc(&schedule.parsed, schedule.zone.as_ref(), now) {
            heap.push(Reverse((next, idx)));
        }
        true
    }
}
