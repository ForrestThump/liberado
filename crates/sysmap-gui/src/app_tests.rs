use super::*;
use std::path::PathBuf;
use sysmap_core::model::{Layer, MapNode, NodeKind};
use sysmap_core::style::{self, Rgb};
use sysmap_core::vocab::{KindSpec, LayerSpec, Vocabulary};

fn map() -> SystemMap {
    SystemMap {
        generated_at: String::new(),
        repository_root: String::new(),
        config_dir: None,
        vocabulary: Vocabulary {
            layers: vec![],
            kinds: vec![],
        },
        nodes: vec![],
        edges: vec![
            MapEdge {
                from: "a".into(),
                to: "b".into(),
                kind: EdgeKind::Dependency,
                label: String::new(),
            },
            MapEdge {
                from: "a".into(),
                to: "c".into(),
                kind: EdgeKind::Dependency,
                label: String::new(),
            },
            MapEdge {
                from: "b".into(),
                to: "c".into(),
                kind: EdgeKind::Dependency,
                label: String::new(),
            },
            MapEdge {
                from: "c".into(),
                to: "d".into(),
                kind: EdgeKind::Dependency,
                label: String::new(),
            },
        ],
    }
}

#[test]
fn selection_scope_stops_at_requested_distance() {
    assert_eq!(
        visible_scope(&map(), Some("a"), false).unwrap(),
        BTreeSet::from(["a".into(), "b".into(), "c".into()])
    );
    assert_eq!(
        visible_scope(&map(), Some("a"), true).unwrap(),
        BTreeSet::from(["a".into(), "b".into(), "c".into(), "d".into()])
    );
}

#[test]
fn no_selection_has_no_edge_scope_filter() {
    assert!(visible_scope(&map(), None, false).is_none());
}

#[test]
fn direct_selection_shows_only_incident_edges() {
    let map = map();
    let scope = visible_scope(&map, Some("a"), false);
    assert!(edge_in_selection(
        &map.edges[0],
        Some("a"),
        false,
        scope.as_ref()
    ));
    assert!(!edge_in_selection(
        &map.edges[2],
        Some("a"),
        false,
        scope.as_ref()
    ));
    let two_hop_scope = visible_scope(&map, Some("a"), true);
    assert!(edge_in_selection(
        &map.edges[2],
        Some("a"),
        true,
        two_hop_scope.as_ref()
    ));
}

#[test]
fn second_hop_edge_in_selection_requires_both_endpoints_in_scope() {
    // The `&&` on line 56 of `edge_in_selection` checks that BOTH endpoints are in the
    // two-hop scope. The `||` mutant flips it: an edge with one endpoint in scope and one
    // out (e.g. `x -> b` where x is unreachable from `a`) would be wrongly reported as
    // selected. The existing test only checks edges where both endpoints ARE in scope,
    // so the `||` mutation passes trivially.
    let map = map();
    let two_hop_scope = visible_scope(&map, Some("a"), true).unwrap();
    let out_of_scope_edge = MapEdge {
        from: "x".into(),
        to: "b".into(),
        kind: EdgeKind::Dependency,
        label: String::new(),
    };
    assert!(
        !edge_in_selection(&out_of_scope_edge, Some("a"), true, Some(&two_hop_scope)),
        "edge with one endpoint outside the two-hop scope must not be selected"
    );
}

#[test]
fn arrowhead_points_in_edge_direction_at_every_zoom_level() {
    for zoom in [MIN_ZOOM, 1.0, MAX_ZOOM] {
        let points = arrow_points(Pos2::new(100.0, 50.0), Vec2::X, zoom);
        assert_eq!(points[0], Pos2::new(100.0, 50.0));
        assert!(points[1].x < points[0].x);
        assert!(points[2].x < points[0].x);
    }
}

#[test]
fn dependency_kind_toggles_are_independent() {
    assert!(edge_kind_visible(
        EdgeKind::Dependency,
        true,
        false,
        false,
        false
    ));
    assert!(!edge_kind_visible(
        EdgeKind::DevelopmentDependency,
        true,
        false,
        false,
        false
    ));
    assert!(edge_kind_visible(
        EdgeKind::DevelopmentDependency,
        false,
        true,
        false,
        false
    ));
    assert!(edge_kind_visible(
        EdgeKind::BuildDependency,
        false,
        false,
        true,
        false
    ));
    assert!(edge_kind_visible(
        EdgeKind::Control,
        false,
        false,
        false,
        true
    ));
    assert!(edge_kind_visible(EdgeKind::Data, false, false, false, true));
}

#[test]
fn only_dependency_fan_in_grows_a_node() {
    let map = map();
    let hub = node_world_size(&map, "c", "same label");
    let outgoing = node_world_size(&map, "a", "same label");
    assert!(hub.x > outgoing.x);
    assert!(hub.y > outgoing.y);
}

#[test]
fn label_font_fits_the_dark_inset() {
    for label in ["short", "liberado-provider-openai-compat"] {
        let size = node_world_size(&map(), "a", label);
        let font = fitted_label_font(label, size);
        let estimated_width = label.chars().count() as f32 * font * 0.58;
        assert!(estimated_width <= size.x - 24.0 + 0.01);
        assert!(font <= (size.y - 16.0) * 0.55 + 0.01);
    }
    let long = "liberado-provider-openai-compat";
    let size = node_world_size(&map(), "a", long);
    assert!(fitted_label_font(long, size) < BASE_LABEL_FONT);
}

fn assert_close(actual: f32, expected: f32) {
    assert_close_tol(actual, expected, 1e-3);
}

fn assert_close_tol(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected}, got {actual}"
    );
}

fn assert_pos(actual: Pos2, expected: Pos2) {
    assert_close(actual.x, expected.x);
    assert_close(actual.y, expected.y);
}

fn assert_rect(rect: Rect, min: Pos2, max: Pos2) {
    assert_pos(rect.min, min);
    assert_pos(rect.max, max);
}

fn headless_input(width: f32, height: f32) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))),
        ..Default::default()
    }
}

fn collect_shapes(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
    match shape {
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_shapes(shape, out);
            }
        }
        other => out.push(other.clone()),
    }
}

fn shapes_from_output(output: &egui::FullOutput) -> Vec<egui::Shape> {
    let mut shapes = Vec::new();
    for clipped in &output.shapes {
        collect_shapes(&clipped.shape, &mut shapes);
    }
    shapes
}

fn shape_texts(shapes: &[egui::Shape]) -> Vec<String> {
    shapes
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

fn render_ui(mut build: impl FnMut(&mut egui::Ui)) -> Vec<egui::Shape> {
    let ctx = egui::Context::default();
    let output = ctx.run_ui(headless_input(900.0, 700.0), |ui| {
        build(ui);
    });
    shapes_from_output(&output)
}

fn paint_shapes(mut build: impl FnMut(&egui::Painter)) -> Vec<egui::Shape> {
    let ctx = egui::Context::default();
    let output = ctx.run_ui(headless_input(800.0, 600.0), |ui| {
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::new("paint-probe"));
        let painter = ui.ctx().layer_painter(layer);
        build(&painter);
    });
    shapes_from_output(&output)
}

fn painted_lines(build: impl FnMut(&egui::Painter)) -> Vec<[Pos2; 2]> {
    paint_shapes(build)
        .into_iter()
        .filter_map(|shape| match shape {
            egui::Shape::LineSegment { points, .. } => Some(points),
            _ => None,
        })
        .collect()
}

fn run_canvas_frame(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) {
    let mut input = headless_input(800.0, 600.0);
    input.events = events;
    let _ = ctx.run_ui(input, |ui| {
        app.canvas(ui);
    });
}

fn layer(id: &str, label: &str, color: &str, blurb: &str, main: bool) -> LayerSpec {
    LayerSpec {
        id: id.to_string(),
        label: label.to_string(),
        color: color.to_string(),
        blurb: blurb.to_string(),
        main,
    }
}

fn kind(id: &str, label: &str, color: &str, blurb: &str) -> KindSpec {
    KindSpec {
        id: id.to_string(),
        label: label.to_string(),
        color: color.to_string(),
        blurb: blurb.to_string(),
        height: 1.4,
    }
}

fn vocab() -> Vocabulary {
    Vocabulary {
        layers: vec![
            layer("kernel", "Kernel", "#4f7ce0", "core logic", true),
            layer("surface", "Surface", "#c0453a", "user interface", true),
            layer("tooling", "Tooling", "#9ab82f", "build helpers", false),
        ],
        kinds: vec![kind("vault", "Vault", "#8a763a", "file store")],
    }
}

fn node(id: &str, label: &str, layer_id: &str, kind_id: &str) -> MapNode {
    MapNode {
        id: id.to_string(),
        label: label.to_string(),
        kind: NodeKind::from(kind_id),
        layer: Layer::from(layer_id),
        description: String::new(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta: BTreeMap::new(),
        enabled: true,
    }
}

fn edge(from: &str, to: &str, kind: EdgeKind, label: &str) -> MapEdge {
    MapEdge {
        from: from.to_string(),
        to: to.to_string(),
        kind,
        label: label.to_string(),
    }
}

fn map_with(nodes: Vec<MapNode>, edges: Vec<MapEdge>) -> SystemMap {
    SystemMap {
        generated_at: "t".into(),
        repository_root: "r".into(),
        config_dir: None,
        vocabulary: vocab(),
        nodes,
        edges,
    }
}

fn sample_map() -> SystemMap {
    let mut alpha = node("alpha", "Alpha", "kernel", "crate");
    alpha.description = "Core alpha".into();
    alpha.deps = vec!["beta".into()];
    alpha.meta.insert("owner".into(), "core".into());
    let mut beta = node("beta", "Beta", "kernel", "crate");
    beta.deps = vec!["alpha".into()];
    let gamma = node("gamma", "Gamma", "surface", "vault");
    let leaf = node("leaf", "Leaf", "tooling", "crate");
    map_with(
        vec![alpha, beta, gamma, leaf],
        vec![
            edge("alpha", "beta", EdgeKind::Dependency, ""),
            edge("beta", "alpha", EdgeKind::Dependency, ""),
            edge("alpha", "gamma", EdgeKind::Data, ""),
            edge("gamma", "alpha", EdgeKind::Control, "request"),
            edge("alpha", "gamma", EdgeKind::DevelopmentDependency, "tests"),
            edge("beta", "gamma", EdgeKind::BuildDependency, "codegen"),
        ],
    )
}

fn sample_app() -> App {
    App::new(sample_map(), PathBuf::from("C:/repo"))
}

fn placed_node(id: &str, wx: f32, wy: f32) -> PlacedNode {
    PlacedNode {
        id: id.to_string(),
        wx,
        wy,
        height: 0.55,
        half: 0.56,
    }
}

fn single_placed(app: &mut App, id: &str, wx: f32, wy: f32) {
    app.placed = BTreeMap::from([(id.to_string(), placed_node(id, wx, wy))]);
}

fn app_with_two_nodes() -> App {
    App::new(
        map_with(
            vec![
                node("a", "Alpha", "kernel", "crate"),
                node("b", "Beta", "kernel", "crate"),
            ],
            vec![edge("a", "b", EdgeKind::Control, "")],
        ),
        PathBuf::from("C:/repo"),
    )
}

#[test]
fn arrow_points_use_exact_tip_normal_and_zoom_scaling() {
    let points = arrow_points(Pos2::new(100.0, 50.0), Vec2::new(0.0, 1.0), 4.0);
    assert_pos(points[0], Pos2::new(100.0, 50.0));
    assert_pos(points[1], Pos2::new(92.85, 37.0));
    assert_pos(points[2], Pos2::new(107.15, 37.0));

    let small = arrow_points(Pos2::new(10.0, 20.0), Vec2::new(1.0, 0.0), 0.25);
    assert_pos(small[0], Pos2::new(10.0, 20.0));
    assert_pos(small[1], Pos2::new(5.0, 22.75));
    assert_pos(small[2], Pos2::new(5.0, 17.25));
}

#[test]
fn ray_rect_distance_handles_axes_and_epsilon_boundaries() {
    let half = Vec2::new(10.0, 20.0);
    assert_close(ray_rect_distance(Vec2::new(1.0, 0.0), half), 10.0);
    assert_close(ray_rect_distance(Vec2::new(0.0, 1.0), half), 20.0);
    assert_close(ray_rect_distance(Vec2::new(2.0, 0.0), half), 5.0);
    assert_close(ray_rect_distance(Vec2::new(0.0, 2.0), half), 10.0);
    assert_close(
        ray_rect_distance(Vec2::new(2.0, 2.0), Vec2::new(100.0, 2.0)),
        1.0,
    );
    assert!(ray_rect_distance(Vec2::new(f32::EPSILON, 0.0), half).is_infinite());
    assert!(ray_rect_distance(Vec2::new(0.0, f32::EPSILON), half).is_infinite());
}

#[test]
fn screen_projects_world_through_zoom_and_pan() {
    let mut app = sample_app();
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, -4.0);
    let placed = placed_node("alpha", 3.0, 4.0);
    assert_pos(app.screen(&placed), Pos2::new(1150.0, -524.0));
}

#[test]
fn node_rect_scales_node_size_and_node_size_falls_back() {
    let mut app = App::new(
        map_with(vec![node("alpha", "Alpha", "kernel", "crate")], Vec::new()),
        PathBuf::from("C:/repo"),
    );
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, -4.0);
    let placed = placed_node("alpha", 3.0, 4.0);
    assert_eq!(app.node_size(&placed), Vec2::new(110.0, 58.0));
    let rect = app.node_rect(&placed);
    assert_rect(rect, Pos2::new(1040.0, -582.0), Pos2::new(1260.0, -466.0));

    let ghost = placed_node("ghost", 0.0, 0.0);
    assert_eq!(app.node_size(&ghost), Vec2::new(110.0, 58.0));
}

#[test]
fn pick_returns_inside_nodes_and_none_outside() {
    let mut app = sample_app();
    app.zoom = 1.0;
    app.pan = Vec2::ZERO;
    single_placed(&mut app, "alpha", 0.0, 0.0);
    assert_eq!(app.pick(Pos2::new(0.0, 0.0)), Some("alpha".into()));
    assert_eq!(app.pick(Pos2::new(500.0, 500.0)), None);
}

#[test]
fn edge_visible_applies_kind_and_selection_filters_with_and() {
    let mut app = sample_app();
    app.show_deps = true;
    app.show_dev_deps = false;
    app.show_build_deps = false;
    app.show_runtime = false;
    app.selected = None;
    let dependency = edge("alpha", "beta", EdgeKind::Dependency, "");
    let development = edge("alpha", "gamma", EdgeKind::DevelopmentDependency, "");
    let control = edge("gamma", "alpha", EdgeKind::Control, "");
    assert!(app.edge_visible(&dependency, &None));
    assert!(!app.edge_visible(&development, &None));
    assert!(!app.edge_visible(&control, &None));

    app.selected = Some("leaf".into());
    let scope = visible_scope(&app.map, Some("leaf"), false);
    assert!(!app.edge_visible(&dependency, &scope));
}

#[test]
fn zoom_at_keeps_pointer_anchored() {
    let mut app = sample_app();
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    app.zoom_at(Pos2::new(100.0, 50.0), 1.5);
    assert_close(app.zoom, 3.0);
    assert_close(app.pan.x, -35.0);
    assert_close(app.pan.y, 5.0);
}

#[test]
fn fit_uses_both_axes_and_centers_world_bounds() {
    let long = "abcdefghijklmnopqrst";
    let mut app = App::new(
        map_with(vec![node("leaf", long, "kernel", "crate")], Vec::new()),
        PathBuf::from("C:/repo"),
    );
    single_placed(&mut app, "leaf", 1.0, 2.0);

    let x_bound = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
    app.fit(x_bound);
    let expected_zoom = 168.0 / 151.6;
    assert_close(app.zoom, expected_zoom);
    assert_close(app.pan.x, 100.0 - 190.0 * expected_zoom);
    assert_close(app.pan.y, 50.0 + 130.0 * expected_zoom);

    single_placed(&mut app, "leaf", 1.0, 2.0);
    let y_bound = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 60.0));
    app.fit(y_bound);
    let expected_zoom = 50.4 / 58.0;
    assert_close(app.zoom, expected_zoom);
    assert_close(app.pan.x, 200.0 - 190.0 * expected_zoom);
    assert_close(app.pan.y, 30.0 + 130.0 * expected_zoom);
}

#[test]
fn world_bounds_include_node_extents_and_handle_empty() {
    let map = map_with(
        vec![
            node("alpha", "Alpha", "kernel", "crate"),
            node("leaf", "abcdefghijklmnopqrst", "kernel", "crate"),
        ],
        Vec::new(),
    );
    let placed = BTreeMap::from([
        ("alpha".to_string(), placed_node("alpha", 0.0, 0.0)),
        ("leaf".to_string(), placed_node("leaf", 1.0, 1.0)),
    ]);
    let (min, max) = world_bounds(&map, &placed).unwrap();
    assert_close(min.x, -55.0);
    assert_close(min.y, -94.0);
    assert_close(max.x, 265.8);
    assert_close(max.y, 29.0);

    let empty = BTreeMap::new();
    assert!(world_bounds(&map, &empty).is_none());
}

#[test]
fn node_world_size_scales_label_width_and_load() {
    let map = map_with(
        vec![node("leaf", "abcdefghijklmnopqrst", "kernel", "crate")],
        Vec::new(),
    );
    let size = node_world_size(&map, "leaf", "abcdefghijklmnopqrst");
    assert_close(size.x, 151.6);
    assert_close(size.y, 58.0);

    let map = map_with(
        vec![
            node("leaf", "Leaf", "kernel", "crate"),
            node("top", "Top", "kernel", "crate"),
        ],
        vec![edge("top", "leaf", EdgeKind::Dependency, "")],
    );
    let scaled = node_world_size(&map, "leaf", "Leaf");
    let load_scale = 1.0 + 2.0_f32.ln() * 0.16;
    assert_close(scaled.x, 110.0 * load_scale);
    assert_close(scaled.y, 58.0 * load_scale);
}

#[test]
fn fitted_label_font_covers_width_growth_and_height_limits() {
    let width_bound = (300.0 - 24.0) / (20.0 * 0.58);
    assert_close(
        fitted_label_font("abcdefghijklmnopqrst", Vec2::new(300.0, 600.0)),
        width_bound,
    );

    let growth_bound = BASE_LABEL_FONT * (500.0_f32 / MIN_NODE_HEIGHT).sqrt();
    assert_close(
        fitted_label_font("a", Vec2::new(1000.0, 500.0)),
        growth_bound,
    );

    let height_bound = (36.05 - 16.0) * 0.55;
    assert_close_tol(
        fitted_label_font("a", Vec2::new(300.0, 36.05)),
        height_bound,
        1e-4,
    );
}

#[test]
fn draw_grid_uses_exact_steps_and_filters_small_steps() {
    let mut app = sample_app();
    app.zoom = 1.5;
    app.pan = Vec2::new(7.0, 11.0);
    let rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(220.0, 170.0));
    let lines = painted_lines(|painter| app.draw_grid(painter, rect));
    assert_eq!(lines.len(), 5);
    for (line, x) in lines.iter().take(3).zip([17.0, 114.5, 212.0]) {
        assert_pos(line[0], Pos2::new(x, 20.0));
        assert_pos(line[1], Pos2::new(x, 170.0));
    }
    for (line, y) in lines.iter().skip(3).zip([31.0, 128.5]) {
        assert_pos(line[0], Pos2::new(10.0, y));
        assert_pos(line[1], Pos2::new(220.0, y));
    }

    app.zoom = 1.0;
    app.pan = Vec2::ZERO;
    let rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(130.0, 65.0));
    let lines = painted_lines(|painter| app.draw_grid(painter, rect));
    assert_eq!(lines.len(), 3);
    assert_pos(lines[0][0], Pos2::new(0.0, 0.0));
    assert_pos(lines[0][1], Pos2::new(0.0, 65.0));
    assert_pos(lines[1][0], Pos2::new(65.0, 0.0));
    assert_pos(lines[1][1], Pos2::new(65.0, 65.0));
    assert_pos(lines[2][0], Pos2::new(0.0, 0.0));
    assert_pos(lines[2][1], Pos2::new(130.0, 0.0));

    app.zoom = 12.0 / GRID_PIXEL_STEP;
    app.pan = Vec2::ZERO;
    let rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(24.0, 12.0));
    assert_eq!(
        painted_lines(|painter| app.draw_grid(painter, rect)).len(),
        3
    );

    app.zoom = 0.1;
    app.pan = Vec2::ZERO;
    let rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(24.0, 12.0));
    assert!(painted_lines(|painter| app.draw_grid(painter, rect)).is_empty());
}

#[test]
fn draw_edge_scales_shaft_and_arrow_between_node_rects() {
    let mut app = app_with_two_nodes();
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    app.placed = BTreeMap::from([
        ("a".to_string(), placed_node("a", 0.0, 0.0)),
        ("b".to_string(), placed_node("b", 1.0, 0.0)),
    ]);
    let control = edge("a", "b", EdgeKind::Control, "");
    let shapes = paint_shapes(|painter| app.draw_edge(painter, &control));
    assert_eq!(shapes.len(), 2);
    let line = shapes
        .iter()
        .find_map(|shape| match shape {
            egui::Shape::LineSegment { points, stroke } => Some((*points, *stroke)),
            _ => None,
        })
        .expect("edge shaft");
    assert_pos(line.0[0], Pos2::new(120.0, 20.0));
    assert_pos(line.0[1], Pos2::new(280.0, 20.0));
    assert_close(line.1.width, 2.2);
    assert_eq!(line.1.color, color32(style::edge_color(EdgeKind::Control)));

    let arrow = shapes
        .iter()
        .find_map(|shape| match shape {
            egui::Shape::Path(path) => Some(path),
            _ => None,
        })
        .expect("arrowhead");
    assert!(arrow.closed);
    assert_eq!(arrow.points.len(), 3);
    assert_pos(arrow.points[0], Pos2::new(280.0, 20.0));
    let base_x = 280.0 - 8.0 * 2.0_f32.sqrt();
    let offset = 8.0 * 2.0_f32.sqrt() * 0.55;
    assert_pos(arrow.points[1], Pos2::new(base_x, 20.0 + offset));
    assert_pos(arrow.points[2], Pos2::new(base_x, 20.0 - offset));
    assert_eq!(arrow.fill, color32(style::arrow_color(EdgeKind::Control)));
}

#[test]
fn draw_edge_skips_short_or_zero_segments_but_draws_unit_length() {
    let mut app = app_with_two_nodes();
    app.zoom = 1.0;
    app.pan = Vec2::ZERO;
    let control = edge("a", "b", EdgeKind::Control, "");

    app.placed = BTreeMap::from([
        ("a".to_string(), placed_node("a", 0.0, 0.0)),
        ("b".to_string(), placed_node("b", 1.0 / WORLD_X_SCALE, 0.0)),
    ]);
    let placed_b = app.placed.get("b").unwrap().clone();
    assert_eq!(
        (app.screen(&placed_b) - app.screen(app.placed.get("a").unwrap())).length(),
        1.0
    );
    assert_eq!(
        paint_shapes(|painter| app.draw_edge(painter, &control)).len(),
        2
    );

    app.placed = BTreeMap::from([
        ("a".to_string(), placed_node("a", 0.0, 0.0)),
        ("b".to_string(), placed_node("b", 0.0, 0.0)),
    ]);
    assert!(paint_shapes(|painter| app.draw_edge(painter, &control)).is_empty());
}

#[test]
fn draw_node_paints_scaled_box_label_inset_and_text() {
    let mut app = App::new(
        map_with(vec![node("alpha", "Alpha", "kernel", "crate")], Vec::new()),
        PathBuf::from("C:/repo"),
    );
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    single_placed(&mut app, "alpha", 0.0, 0.0);
    let placed = app.placed.get("alpha").unwrap().clone();
    let shapes = paint_shapes(|painter| app.draw_node(painter, &placed, None));
    assert_eq!(shapes.len(), 3);

    let rects: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Rect(rect) => Some(rect),
            _ => None,
        })
        .collect();
    let outer = rects
        .iter()
        .find(|rect| rect.fill == Color32::from_rgb(79, 124, 224))
        .expect("node fill");
    assert_rect(outer.rect, Pos2::new(-100.0, -38.0), Pos2::new(120.0, 78.0));
    assert_eq!(outer.corner_radius, egui::CornerRadius::same(10));
    assert_close(outer.stroke.width, 3.6);
    assert_eq!(outer.stroke.color, Color32::from_rgb(141, 170, 235));
    assert_eq!(outer.stroke_kind, StrokeKind::Outside);

    let inset = rects
        .iter()
        .find(|rect| rect.fill == Color32::from_black_alpha(215))
        .expect("label inset");
    assert_rect(inset.rect, Pos2::new(-88.0, -26.0), Pos2::new(108.0, 66.0));
    assert_eq!(inset.corner_radius, egui::CornerRadius::same(6));

    let text = shapes
        .iter()
        .find_map(|shape| match shape {
            egui::Shape::Text(text) => Some(text),
            _ => None,
        })
        .expect("node label");
    assert_eq!(text.galley.job.text, "Alpha");
    assert_close(text.galley.job.sections[0].format.font_id.size, 28.0);

    app.zoom = 0.25;
    app.pan = Vec2::new(10.0, 20.0);
    let shapes = paint_shapes(|painter| app.draw_node(painter, &placed, None));
    assert!(
        !shapes
            .iter()
            .any(|shape| matches!(shape, egui::Shape::Text(_)))
    );
}

#[test]
fn draw_node_highlights_selection_scope_and_dimmed_neighbors() {
    let mut app = App::new(
        map_with(vec![node("alpha", "Alpha", "kernel", "crate")], Vec::new()),
        PathBuf::from("C:/repo"),
    );
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    single_placed(&mut app, "alpha", 0.0, 0.0);
    let placed = app.placed.get("alpha").unwrap().clone();
    let fill_of = |shapes: &[egui::Shape], expected: Color32| {
        shapes
            .iter()
            .any(|shape| matches!(shape, egui::Shape::Rect(rect) if rect.fill == expected))
    };

    app.selected = Some("alpha".into());
    let shapes = paint_shapes(|painter| app.draw_node(painter, &placed, None));
    assert!(fill_of(&shapes, Color32::from_rgb(255, 216, 90)));

    app.selected = None;
    let scope: BTreeSet<String> = BTreeSet::from(["alpha".into()]);
    let shapes = paint_shapes(|painter| app.draw_node(painter, &placed, Some(&scope)));
    assert!(fill_of(&shapes, Color32::from_rgb(114, 150, 230)));

    app.selected = Some("other".into());
    let shapes = paint_shapes(|painter| app.draw_node(painter, &placed, None));
    assert!(fill_of(&shapes, Color32::from_rgb(28, 43, 78)));
}

#[test]
fn node_detail_shows_metadata_relationships_and_cycle_warning() {
    let app = sample_app();
    let shapes = render_ui(|ui| app.node_detail(ui, "alpha"));
    let texts = shape_texts(&shapes);
    for expected in [
        "Alpha",
        "crate - layer: kernel",
        "Core alpha",
        "Production dependency cycle: alpha -> beta",
        "owner: core",
        "Outgoing - this node depends on or sends to",
        "Incoming - these nodes depend on or send to this",
        "dependency -> beta",
        "data -> gamma",
        "development dependency -> gamma: tests",
        "control -> gamma: request",
    ] {
        assert!(
            texts.iter().any(|text| text == expected),
            "missing {expected:?} in {texts:?}"
        );
    }

    let missing = render_ui(|ui| app.node_detail(ui, "missing"));
    assert!(shape_texts(&missing).is_empty());
}

#[test]
fn relationship_list_formats_empty_outgoing_and_incoming_edges() {
    let outgoing_edges = vec![
        edge("a", "b", EdgeKind::Dependency, ""),
        edge("a", "c", EdgeKind::Control, "request"),
    ];
    let outgoing: Vec<&MapEdge> = outgoing_edges.iter().collect();
    let outgoing_texts = shape_texts(&render_ui(|ui| {
        relationship_list(ui, "Outgoing", &outgoing, true);
    }));
    assert_eq!(
        outgoing_texts,
        vec!["Outgoing", "dependency -> b", "control -> c: request"]
    );

    let incoming_edges = vec![edge("d", "a", EdgeKind::Data, "")];
    let incoming: Vec<&MapEdge> = incoming_edges.iter().collect();
    let incoming_texts = shape_texts(&render_ui(|ui| {
        relationship_list(ui, "Incoming", &incoming, false);
    }));
    assert_eq!(incoming_texts, vec!["Incoming", "data -> d"]);

    let empty: Vec<&MapEdge> = Vec::new();
    let empty_texts = shape_texts(&render_ui(|ui| {
        relationship_list(ui, "Empty", &empty, true);
    }));
    assert_eq!(empty_texts, vec!["Empty", "None"]);
}

#[test]
fn cycle_warning_only_matches_cycle_members() {
    let cycles = vec![vec!["alpha".to_string(), "beta".to_string()]];
    let member = shape_texts(&render_ui(|ui| {
        show_cycle_warning(ui, &cycles, "beta");
    }));
    assert_eq!(member, vec!["Production dependency cycle: alpha -> beta"]);

    let other = shape_texts(&render_ui(|ui| {
        show_cycle_warning(ui, &cycles, "gamma");
    }));
    assert!(other.is_empty());
}

#[test]
fn metadata_labels_are_rendered_only_when_present() {
    let mut with_meta = node("alpha", "Alpha", "kernel", "crate");
    with_meta.meta.insert("owner".into(), "core".into());
    with_meta.meta.insert("tier".into(), "1".into());
    let texts = shape_texts(&render_ui(|ui| show_metadata(ui, &with_meta)));
    assert!(texts.iter().any(|text| text == "owner: core"));
    assert!(texts.iter().any(|text| text == "tier: 1"));

    let empty = node("beta", "Beta", "kernel", "crate");
    assert!(shape_texts(&render_ui(|ui| show_metadata(ui, &empty))).is_empty());
}

#[test]
fn legend_rows_paint_swatch_and_arrow_shapes() {
    let shapes = render_ui(|ui| {
        swatch_row(ui, Rgb::new(1, 2, 3), "Layer X", "layer blurb");
    });
    let texts = shape_texts(&shapes);
    assert!(texts.iter().any(|text| text == "Layer X"));
    assert!(texts.iter().any(|text| text == "layer blurb"));
    assert!(shapes.iter().any(|shape| {
        matches!(shape, egui::Shape::Rect(rect) if rect.fill == Color32::from_rgb(1, 2, 3))
    }));

    let shapes = render_ui(|ui| {
        edge_row(ui, EdgeKind::Data, "data flow");
    });
    let texts = shape_texts(&shapes);
    assert!(texts.iter().any(|text| text == "data flow"));
    assert!(shapes.iter().any(|shape| match shape {
        egui::Shape::LineSegment { stroke, .. } => {
            stroke.width == 3.0 && stroke.color == color32(style::edge_color(EdgeKind::Data))
        }
        _ => false,
    }));
    assert!(shapes.iter().any(|shape| match shape {
        egui::Shape::Path(path) => path.fill == color32(style::arrow_color(EdgeKind::Data)),
        _ => false,
    }));
}

#[test]
fn color32_converts_rgb_channels() {
    assert_eq!(color32(Rgb::new(1, 2, 3)), Color32::from_rgb(1, 2, 3));
}

#[test]
fn app_ui_renders_toolbar_sidebar_details_and_canvas() {
    let mut app = sample_app();
    app.zoom = 1.0;
    app.pan = Vec2::ZERO;
    app.needs_fit = false;
    let mut frame = eframe::Frame::_new_kittest();
    let ctx = egui::Context::default();
    let output = ctx.run_ui(headless_input(1400.0, 900.0), |ui| {
        <App as eframe::App>::ui(&mut app, ui, &mut frame);
    });
    let texts = shape_texts(&shapes_from_output(&output));
    for expected in [
        "Liberado system map (2D)",
        "Legend",
        "Click a node to isolate its directed relationships and inspect it.",
        "Alpha",
    ] {
        assert!(
            texts.iter().any(|text| text == expected),
            "missing {expected:?} in {texts:?}"
        );
    }
}

#[test]
fn canvas_drag_pans_by_pointer_delta() {
    let ctx = egui::Context::default();
    let mut app = sample_app();
    app.needs_fit = false;
    app.zoom = 1.0;
    app.pan = Vec2::ZERO;
    let start = Pos2::new(100.0, 100.0);
    let end = Pos2::new(130.0, 120.0);
    run_canvas_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(start)]);
    run_canvas_frame(
        &ctx,
        &mut app,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        }],
    );
    run_canvas_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(end)]);
    assert_close(app.pan.x, 30.0);
    assert_close(app.pan.y, 20.0);
}

#[test]
fn canvas_wheel_zooms_at_hovered_pointer() {
    let ctx = egui::Context::default();
    let mut app = sample_app();
    app.needs_fit = false;
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    let pointer = Pos2::new(100.0, 50.0);
    run_canvas_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pointer)]);
    run_canvas_frame(
        &ctx,
        &mut app,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 0.5),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::default(),
        }],
    );
    let factor = (0.5_f32 * 0.0015).exp();
    let expected_zoom = 2.0 * factor;
    assert_close(app.zoom, expected_zoom);
    assert_close(app.pan.x, 100.0 - (100.0 - 10.0) / 2.0 * expected_zoom);
    assert_close(app.pan.y, 50.0 - (50.0 - 20.0) / 2.0 * expected_zoom);
}

#[test]
fn canvas_ignores_wheel_at_epsilon_scroll() {
    let ctx = egui::Context::default();
    let mut app = sample_app();
    app.needs_fit = false;
    app.zoom = 2.0;
    app.pan = Vec2::new(10.0, 20.0);
    run_canvas_frame(
        &ctx,
        &mut app,
        vec![egui::Event::PointerMoved(Pos2::new(100.0, 50.0))],
    );
    run_canvas_frame(
        &ctx,
        &mut app,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, f32::EPSILON),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::default(),
        }],
    );
    assert_eq!(app.zoom, 2.0);
    assert_eq!(app.pan, Vec2::new(10.0, 20.0));
}
