# 0014. Schedule BP waits independently of scene redraws

**Status** — Accepted

**Date** — 2026-12-27

## Context

In BGI 1.656.2, the loop at `0x497A6C` dispatches threads through
`0x497D60`. The timed procedure installed by [80:5C](../api/80.md#805c)
stores an absolute millisecond deadline at `0x436CC0` and checks it at
`0x436D10`. The loop separately checks for a due redraw at `0x46BD50`.
On an idle iteration it can wait using the setting from
[80:52](../api/80.md#8052).

The Amairo Chocolata bootstrap requests a 2 ms idle wait, sets the redraw
rate to 1000 and enables forced presentation. In the café scene, the script
stages a copy of the old scene, waits 5 ms and starts a crossfade. Polling
BP once per 16 ms sample prolonged the staging step. A second fault exposed
the incoming sprites over the captured scene whenever the wait crossed a
display refresh.

## Decision

Use one engine clock for the root and runnable child threads. Visit timed
procedure deadlines in order within each elapsed host interval, including
new waits installed while resuming a thread. Consume input edges once and
keep host audio time independent of the number of scheduler passes.

Desktop requests an early update on input or a timer deadline. A delayed
callback can cross several deadlines. Hosts that supply their own callbacks
use the same scheduler and carry fractional milliseconds forward. Sample
frame-based animation and scripted input separately from early desktop
wakes. Headless replay keeps a deterministic 16 ms sample interval.

Keep redraw requests pending until the redraw is due and either the gate
is open or forced presentation is active. In the modern zero-rate handler,
[90:02](../api/90.md#9002) clears the interval and deadline. The engine
still needs a redraw request.
A full request survives subsequent partial requests. Detect changes in
visible scene inputs for producers that do not request a redraw explicitly.
[91:00](../api/91.md#9100) may present the retained frame without advancing
the scene deadline.

Preserve the identity of a priority capture through an exact full bitmap
copy. When that copy covers the scene, draw projected sprites behind it
even while the secondary image is absent. Invalidate the identity when
the destination pixels change.

## Consequences

A short wait can finish within one sample or cross a refresh boundary.
Both paths must preserve the old scene until the fade begins. Replay
checks should follow the script and compare adjacent images around the
transition, since a corrected wait can change later frame numbers.

Host callbacks and display hardware still determine when pixels reach
the screen. A requested 1 ms redraw interval does not guarantee 1000
visible frames per second.
