# Architecture decision records

One file per decision, numbered in order. Each record says what was decided,
why, what evidence it rests on, and — for work in progress — where it stopped,
so a new session can resume from the record instead of re-reading old
transcripts or re-running IDA.

| # | Title | Status |
|---|---|---|
| [0001](0001-reverse-workflow-and-reference-binaries.md) | Reverse workflow and reference binaries | Accepted |
| [0002](0002-d0-logic-extension.md) | 0xD0 is the logic extension (grid field, space, search worker) | Done |
| [0003](0003-selector-exactness-audit.md) | Every native selector matches BGI 1.622 exactly | In progress |
| [0004](0004-windows-filesystem-emulation.md) | Non-Windows hosts emulate the Windows filesystem namespace | Proposed |
| [0005](0005-vm-value-model.md) | The VM uses BGI 1.622's value and address model | In progress |
| [0006](0006-houkago-fd-runtime-limits.md) | Houkago Cinderella FD runtime limits | Startup limits verified; remaining differences open |
| [0007](0007-defer-dll-plugins-until-required.md) | Defer DLL plugins until required by a game | Accepted |
| [0008](0008-bgi-versioned-compatibility.md) | Select native behavior by BGI compatibility and engine version | Accepted |
| [0009](0009-game-text-encodings.md) | Configure system and BCS text encodings separately | Accepted |
| [0010](0010-bp-api-set-detection-cache.md) | Cache BP API set detection by script fingerprint | Accepted |
| [0011](0011-ps-vita-image-and-text-performance.md) | Scope image and text performance trade-offs to PS Vita | Accepted |
| [0012](0012-shared-api-capacities.md) | Use the largest verified capacity for equivalent BGI calls | Accepted |
| [0013](0013-wave-master-local-media-installation.md) | Install WaveMaster games from local directories | Accepted |
| [0014](0014-bp-deadlines-and-presentation.md) | Schedule BP waits independently of scene redraws | Accepted |

Template: `# NNNN. Title`, then **Status**, **Context**, **Decision**,
**Consequences**, and (while open) **Progress / next step**.
