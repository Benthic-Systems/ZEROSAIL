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
| SAINTGRAPH | Game and account data extraction, inspection and analysis. | Under development (gated): the repository is published and an offline asset-provider implementation is merged, but the identity gate (Phase 0) remains FAIL (A1) / STOP. Account sweep, screen detection and the live identity join have no implementation. No working account extraction is claimed. |
| MEUNIERE | FGO automation toolkit using adb, combining functionality inspired by FGA and FGO-py. | Under development. The live driver work was merged into `main` (PR #13), and the offline D-5 authorization record validator was merged into `main` (PR #22). The turn-boundary gate (item (B)) remains parked after three failed attempts. Offline mocked settle, dismissal and marker-guard work is unvalidated live. Offline Windows CI with pinned test dependencies is merged. Not complete. |
| HOLMES | Offline team-composition ranking for expected damage per turn (O1). | Under development: the repository is published, with the Phase 1 O1 calculator merged in `main` and non-production synthetic search experiments. No production general-roster search, SAINTGRAPH integration or Craft Essence handling exists; Phase 2 is blocked. |
| ANIMUSPHERE | Summoning and gacha analysis utility. | Optional companion tool, not a core requirement of ZEROSAIL; independently developed as a public project, with its integration into ZEROSAIL on hold by user decision. |

Notes on the statuses:

- SAINTGRAPH: the repository is published. The Atlas Academy asset provider is
  implemented and offline-tested against saved real responses
  (`saintgraph/assets/`). The identity gate (Phase 0) remains FAIL (A1) /
  STOP; the identity analysis helpers that replay the predeclared rules are
  not in the published tree. Identity analysis fixtures, tests and a
  proposed gate amendment exist on a local branch; the amendment is a proposal
  only and is not adopted, and no gate pass is claimed. Account sweep, screen
  detection and the live identity join have no implementation yet, and no live
  testing of the scan pipeline has been done. Do not describe the tool as
  able to extract account data.
- MEUNIERE: the open turn-boundary gate leaves the live path
  unvalidated. Item (B) is parked after three failed attempts, and
  the `feature/live-command` branch carries a design note (commit `8bdd80f`)
  for resuming it. The `live` command exists but is not validated against a
  guest. Offline mocked settle and dismissal work has passing tests on
  `feature/tap-timing-safety`. The published `feature/post-card-settle-polling`
  branch ([PR #4](https://github.com/Benthic-Systems/MEUNIERE/pull/4), merged
  into `feature/live-command`) adds post-card settle
  polling, capped results dismissal and Attack bridging; the stacked
  `feature/marker-guard-contract` branch
  ([PR #5](https://github.com/Benthic-Systems/MEUNIERE/pull/5), merged into
  `feature/post-card-settle-polling`) adds a post-pick marker guard with a
  detector contract, default off. Real badge recognition remains unvalidated
  (the positive path is a synthetic fixture; only saved-frame negatives are
  real images), so the guard stays off. The offline acceptance numbers come
  from recorded 1024x768 frames, not a live battle. The merged offline Windows
  CI ([PR #16](https://github.com/Benthic-Systems/MEUNIERE/pull/16)) runs the
  mocked suite with pinned offline test dependencies
  ([PR #17](https://github.com/Benthic-Systems/MEUNIERE/pull/17):
  opencv-python-headless 5.1.0.95, NumPy 2.5.5, Python 3.14.11); it validates
  nothing live. The offline D-5 authorization record validator
  (`tools/d5_authorization.py`) reached `main` through
  [PR #22](https://github.com/Benthic-Systems/MEUNIERE/pull/22), following
  [PR #11](https://github.com/Benthic-Systems/MEUNIERE/pull/11) on
  `feature/live-command`. It checks a proposed record's shape and scope only
  and explicitly grants no authorization. The optional results-display
  template and coordinates are unvalidated and are not in the repository. Do
  not describe the tool as finished or live-validated.
- HOLMES: the [published repository](https://github.com/Benthic-Systems/HOLMES)
  contains the Phase 1 O1 calculator and the spec-correction,
  synthetic-search and Phase 2 contract work. The Phase 1 work was developed
  on `feature/phase1-o1` and the rest on
  `feature/o1-spec-corrections-tests`; both are merged into `main` through
  [PR #3](https://github.com/Benthic-Systems/HOLMES/pull/3). The predeclared V1-V8 gate passed with
  zero divergence; SC-1 to SC-7 are recorded in `docs/SPEC-CORRECTIONS.md`.
  O1 is a single objective with no weighted sum. The synthetic export adapter
  is a test double, not SAINTGRAPH integration. Documentation and the MIT
  license are published in `main`. HOLMES Phase 1 and the export
  count-attestation hardening are merged in `main`; the hardening landed in
  stacked pull requests
  [PR #1](https://github.com/Benthic-Systems/HOLMES/pull/1)
  (`codex/completeness-hardening`) and
  [PR #2](https://github.com/Benthic-Systems/HOLMES/pull/2)
  (`feature/capture-count-attestation`): the attestation verifies a
  hash-chained ledger delivered outside the export, but matching counts and
  hash chains do not prove capture-time completeness or independent
  provenance. Phase 2 remains blocked pending verified SAINTGRAPH data and CE
  decisions;
  `docs/PHASE2-INTEGRATION-CONTRACT.md` records the contract but does not
  unblock it. General-roster search exists only as a non-production synthetic
  experiment, and Craft Essence handling and MEUNIERE macro output are not
  implemented.
- ANIMUSPHERE: "optional" and "on hold" are not the same as "planned" or
  "under development"; the tool is independently developed and is not
  required by ZEROSAIL; its integration with ZEROSAIL remains on hold by
  user decision.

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

Each tool maintains its documentation in its own project. The catalog links
to the published HOLMES repository. No dedicated tool pages are maintained
in this repository.
