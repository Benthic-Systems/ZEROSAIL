# GRANCAVALLO ecosystem

GRANCAVALLO is the official umbrella name for the software ecosystem that
supports [ZEROSAIL](../README.md). It groups the supporting software tools
developed around the primary Fate/Grand Order research project. This page is
the canonical overview: it defines the identity hierarchy, states what the
name does not mean, records the naming reference and catalogs the current
members with honest development statuses.

## Identity hierarchy

The ecosystem has four distinct levels. Each level has its own identity and
must not be confused with the others.

- **Level 1 - Benthic Systems**: the developer and maintainer of the software
  projects. Benthic Systems is the organization behind ZEROSAIL and the
  supporting tools.
- **Level 2 - ZEROSAIL**: the primary Fate/Grand Order research and development
  project. It is the reason the supporting tools exist; see the
  [README](../README.md) for its scope and current status.
- **Level 3 - GRANCAVALLO**: the umbrella ecosystem encompassing the supporting
  software tools developed to assist ZEROSAIL. It is a name for a collection
  of tools, not an organization or a project of its own.
- **Level 4 - individual tools**: independent projects within GRANCAVALLO. Each
  tool retains its own name, repository, identity and development
  responsibility. Membership does not transfer ownership or merge code.

The relationship is one-way: Benthic Systems develops the projects, ZEROSAIL
is the primary project, and GRANCAVALLO names the supporting tools around it.

## What GRANCAVALLO is NOT

To keep the name precise, GRANCAVALLO is explicitly not any of the following:

- A new company or organization. Benthic Systems remains the developer and
  maintainer of the software projects.
- A replacement for Benthic Systems, for ZEROSAIL, or for any tool's own name.
- A separate research project with its own goals, results or scorecard.
- A product, brand or distribution; it does not package or ship the tools.
- An owner of the member tools. Each tool keeps its own repository, identity
  and development responsibility.
- A claim that any member tool is implemented, integrated or complete. The
  statuses in the [catalog](#tool-catalog) are deliberately separate.

## Naming reference

The name references Da Vinci's Gran Cavallo and its association with the
Shadow Border crew's journey in Fate/Grand Order. It is presented publicly as
a coherent collection of independently maintained tools that support
ZEROSAIL. The reference is a naming device only: it implies no game asset,
no affiliation with the game's publishers, and no change to any tool name.

## Tool catalog

The catalog lists exactly five members. Statuses are recorded as observed and
are kept distinct; planned functionality is not described as implemented.
No member is part of ZEROSAIL's code or its scored measurements. Each status
reflects the tool's published repository at the time of writing.

| Tool | Purpose | Development status |
|---|---|---|
| SAINTGRAPH | Account data collection and export for FGO research. | Early development; offline asset provider available. |
| MEUNIERE | Automated battle inputs for controlled FGO experiments. | Development version; live operation not yet validated. |
| HOLMES | Offline combat calculations and team composition planning. | Preliminary damage calculator under development. |
| ANIMUSPHERE | Summoning probability and Saint Quartz planning calculator. | Available as a web application. |
| SION | Offline asset inspection and texture export. | CLI source available on `main`, version 0.2.0; no official release. |

Merged functionality and public branches are kept separate below. A public
branch is not a claim of finished or validated capability.

Notes on the statuses:

- SAINTGRAPH: [published repository](https://github.com/Benthic-Systems/SAINTGRAPH).
  The offline Atlas Academy asset provider is merged in `main`
  ([PR #1](https://github.com/Benthic-Systems/SAINTGRAPH/pull/1)) and is
  offline-tested against saved real responses. The identity gate (Phase 0)
  remains FAIL (A1) / STOP as stated in its README; recorded open items
  include rarity unreadable, no real grid fixture and portrait equivalence
  unproven. Account sweep, screen
  detection and the identity join have no implementation, and no live testing
  of the scan pipeline has been done. Account data extraction is not
  implemented in the published code.
- MEUNIERE: [published repository](https://github.com/Benthic-Systems/MEUNIERE).
  Merged to `main`: the live-command candidate
  ([PR #13](https://github.com/Benthic-Systems/MEUNIERE/pull/13)), which
  includes post-card settle polling and the default-off marker guard
  ([PR #4](https://github.com/Benthic-Systems/MEUNIERE/pull/4),
  [PR #5](https://github.com/Benthic-Systems/MEUNIERE/pull/5)), offline
  Windows CI ([PR #16](https://github.com/Benthic-Systems/MEUNIERE/pull/16)),
  pinned offline test dependencies
  ([PR #17](https://github.com/Benthic-Systems/MEUNIERE/pull/17)) and the
  offline D-5 authorization record validator
  ([PR #22](https://github.com/Benthic-Systems/MEUNIERE/pull/22); it checks a
  record's shape and scope only and grants no authorization). The
  turn-boundary gate remains open, so the `live` command is not validated
  against a guest, and the marker guard stays off because real badge
  recognition is unvalidated. Public branches (for example
  `feature/live-command`, `feature/post-card-settle-polling`,
  `feature/marker-guard-contract`, `feature/tap-timing-safety`) remain for
  history and in-progress work; branch contents are not validated capability.
  The live path has no validated end-to-end run.
- HOLMES: [published repository](https://github.com/Benthic-Systems/HOLMES).
  Merged in `main`: the Phase 1 O1 calculator and its spec corrections
  ([PR #3](https://github.com/Benthic-Systems/HOLMES/pull/3)), followed by
  later hardening and documentation merges. The current calculator evaluates
  a frozen example roster and declared compositions. General-roster search
  and live game integration are not implemented. Phase 2 remains blocked
  pending verified SAINTGRAPH data and Craft Essence decisions; the
  integration contract records the work but does not unblock it.
- ANIMUSPHERE: [public project](https://github.com/Benthic-Systems/ANIMUSPHERE),
  with the calculator available as
  [the ANIMUSPHERE web app](https://benthic-systems.github.io/ANIMUSPHERE/).
  It is an independent project, not a requirement of ZEROSAIL, and it is not
  integrated into ZEROSAIL. It estimates pulls and Saint Quartz for featured
  SSR copies, including the 330-summons guaranteed summon.
- SION: [published repository](https://github.com/Benthic-Systems/SION).
  The CLI (source on `main`, version 0.2.0, Python 3.10 or newer) inspects local FGO asset
  indexes and UnityFS graphics, and can export one selected Texture2D or
  Sprite as a PNG with provenance. It does not download game assets, launch
  the game, access accounts or devices, modify the input, or extract the
  whole game.

## Development responsibility

- Benthic Systems develops and maintains ZEROSAIL, the primary project.
- Each GRANCAVALLO member is developed and maintained on its own terms. The
  umbrella name adds no shared code, no shared release process and no shared
  ownership.
- Supporting tools may assist ZEROSAIL research, but they are not part of
  ZEROSAIL's build, GUI or scored measurements. Tool changes do not change
  ZEROSAIL's status.
- Status labels in this document describe the state at the time of writing.
  Per-tool detail belongs in each tool's own documentation and repository.

## Documentation links

- [ZEROSAIL README](../README.md): primary project scope, status and quick
  start.
- [Architecture](architecture.md): ZEROSAIL code map and data flow.
- [Development](development.md): build, layout and environment.
- [Experiments index](experiments/README.md): per-guest evidence records.

Each tool maintains its documentation in its own project, and the catalog
links to each published tool repository. No dedicated tool pages are
maintained in this repository.
