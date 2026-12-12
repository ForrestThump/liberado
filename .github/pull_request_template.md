## Row and outcome

Row: `<id and name, or "proposed — added in this pull request">`

Advances outcome: `<name from GOALS.md, and the open outcome from ROADMAP.md>`

## Still open

Confirmed by: `<git log, search, and code evidence>`

## Mutation evidence

Add one entry for each changed behavior. Confirm that the mutation applied before running the test.

### `<behavior>` — `<file:line>`

Broke it by: `<one-line change>`

```text
<test name and failure output>
```

Restored result: `<passing command and result>`

## Real-path evidence

`<How the test or verification drives the production path, or why that path cannot be driven>`

## Where it goes

`kernel | pack` — `<why a second pack would or would not need this>`

## Integration

- Base: `<develop | main | predecessor>`
- Base SHA: `<sha>`
- Predecessor: `<row or none>`
- Shared files: `<paths or none>`
- Merge order: `<after row, or directly after the base>`

## Independent review

Reviewer: `<the agent or review system that posted the formal GitHub review>`

The author does not approve their own pull request. The review must be a real GitHub pull-request
review, posted by a reviewer with fresh context.

## Not done

`<Any acceptance item not satisfied, and why>`
