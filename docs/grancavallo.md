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

The catalog lists exactly four members. Statuses are recorded as observed and
are kept distinct; planned functionality is not described as implemented.
No member is part of ZEROSAIL's code or its scored measurements.

| Tool | Purpose | Development status |
|---|---|---|
| SAINTGRAPH | Game and account data extraction, inspection and analysis. | Planned / early scaffold: a local skeleton repo holds design specs and hard rules, but there is no implementation yet; local-only. No working extraction is claimed. |
| MEUNIERE | FGO automation toolkit using adb, combining functionality inspired by FGA and FGO-py. | Under development: live command work exists on an unmerged `feature/live-command` branch; the core live path is validated except one open turn-boundary gate, which is parked after three failed attempts. Not complete and not merged to the project's main branch. |
| HOLMES (Team Composition Optimizer) | Offline team-composition ranking and fixed-slot planning (damage, turns, clear time and survival estimates); never chooses or adapts cards in a measured window. | Planned (specification only): the official name is HOLMES (decided 2026-12-16); a local-only skeleton repository (no remote) holds a package layout, placeholder modules, a config example and a design-pending note, but there is no implementation. |
| ANIMUSPHERE | Summoning and gacha analysis utility. | Optional companion tool, not a core requirement of ZEROSAIL; an independent public project currently on hold by user decision, with no integration. |

Notes on the statuses:

- SAINTGRAPH: the design specs and hard rules are documentation only; treat
  the tool as planned until an implementation exists.
- MEUNIERE: the open turn-boundary gate keeps the live path out of the
  project's main branch. Item (B) is parked after three failed attempts, and
  the branch carries a design note (commit `8bdd80f`) for resuming it. Do not
  describe the tool as finished or merged.
- HOLMES: named 2026-12-16 (the earlier descriptive label was "Team
  Composition Optimizer"). The name is official. The specification is
  `E:\digitalis\part2\reports\zerosail-team-comp-calculator-spec-2026-12-16.md`;
  a local-only skeleton repository exists at `E:\HOLMES` on `main` at
  `b91d541` (no remote; package layout, placeholder modules, config example,
  design-pending note, passing placeholder tests). There is no
  implementation; do not describe any optimizer functionality as implemented.
- ANIMUSPHERE: "optional" and "on hold" are not the same as "planned" or
  "under development"; the tool is an independent project that is not
  required by ZEROSAIL and is not being integrated.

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

No per-tool documentation or repository links are listed here: none of the
four tools has a dedicated page in this repository, and this document does
not invent URLs. Each tool's documentation is maintained in that tool's own
project.
