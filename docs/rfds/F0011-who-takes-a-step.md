# F0011 - Who takes a step: one role per action

- Feature Name: `inputs`, `environment`, roles
- Status: Draft (fork: joshvera/spock `test-generation`). A fork RFD, not proposed upstream.
- Author: Josh Vera
- Start Date: 2026-12-08
- Builds on: [RFD0008](RFD0008-trace-validation.md) (`hidden`), [F0001](F0001-fork-extensions.md)
  (cases, `drivable`), [F0010](F0010-steps-a-rig-doesnt-drive.md) (`driven`, `environment`,
  `owes`)

The Dec 8 trunk review found four overlapping ownership terms, `hidden`, `drivable`,
`driven`/`environment`, and the driver's `Unsupported`, each decided in its own place. It asked
for one per-action declaration that `types`, `cases`, `walk` and the harness all read, before
F0010 (PR 88) merges. This RFD defines it and moves every reader onto it.

## 1. The role of an action

Every step action of a model (an action with `self: State`, but `init` and `next`) has one
**role**, a pair:

- **giver**: who makes the step happen. `test`, a test's input; `system`, the implementation's
  own; or `environment`, everything else the implementation doesn't control (a network
  losing a message).
- **seen**: whether the implementation's log shows it. `logged` or `hidden`.

| giver \ seen | logged | hidden |
|---|---|---|
| test | an **input**: a driver gives it, a case expects it taken or refused | refused: a test gives only what it sees |
| system | an **own** step: a test waits for it (F0010) | an **internal** step: closure (RFD0008), and it owes fairness (F0010) |
| environment | refused: a test drives a visible environment as an input | an **environment** step: closure (RFD0008), and the system owes nothing for it (F0010) |

`Model::role(action) -> Role` (`spock_ir`; `Role { giver: Giver, seen: Visibility }`) is the
only place that decides it. The model's
settings say it:

- `hidden = [..]` (RFD0008, upstream's): the `seen` axis.
- `inputs = [..]` (was `driven`, F0010): the logged actions that are the test's. Every other
  logged action is the system's own.
- `environment = [..]` (F0010): the hidden actions that are the environment's. Every other
  hidden action is the system's internal step. Needs `inputs`.

A model without `inputs` keeps today's meaning: every logged action is an input, every hidden
one the environment's. So a model that says nothing behaves as before this RFD, and `owes`
refuses it (nothing is the system's).

`driven` is renamed `inputs`: a case's `inputs` are the test's inputs, so the setting now says
which actions can be one; and `driven` sat next to F0001's `drivable` with a different meaning.

## 2. What each reader derives

| Reader | Before | After |
|---|---|---|
| trace closure (RFD0008) | `hidden` | `seen = hidden` |
| `owes` (F0010) | `driven`, `environment`, `hidden` | `giver` |
| `spock types` driver methods | every non-hidden step action | `giver = test` |
| `spock types` own steps | none (rigs list them by hand) | `OWN`, the `giver = system, seen = logged` actions; left out where there are none, so other drivers are unchanged |
| coverage JSON, `generate` | `hidden` | `roles` by name (`{"giver", "seen"}`), and `hidden` derived from them |
| cases: `expect` | `either` for a hidden action, from `hidden` | `either` for `seen = hidden`, from `roles`: an input is given and an own step waited for |
| `generate` reasons, `drivable` | `hidden_action`, `hidden_prefix` | the same reasons, from `seen = hidden` |
| `requires` goals | not hidden | `seen = logged` |
| harness (testbed) | `Target::own`, a list by hand | the session's `{"roles": true}`; a rig says only whether it waits (`Target::waits`) |
| `owes` errors, docs | `driven` | `inputs` |

`drivable` keeps its F0001 meaning, "a driver can give or wait for this case's every step":
only a hidden step makes a case undrivable, so an own step is drivable, since a rig waits for
it. `generate`'s `hidden_action` and `hidden_prefix` keep their names, because that is still
exactly what they say.

## 3. The three `Unsupported`s

They are not ownership and stay separate; this RFD fixes their names' scope:

- `cover::Unsupported` (engine): a coverage family the model can't have (step constraints).
- `generate`'s `Search::Unsupported { reason }`: a goal `generate` won't drive. Its
  ownership reasons, `hidden_action` and `hidden_prefix`, now read roles.
- The driver's `Applied::Unsupported` (generated code): a step this driver can't give, a
  limit of the driver, never of the model. A step that isn't the test's is no longer
  generated as a driver method at all.

## 4. Not done

- Visible environment steps (`environment`, `logged`): a rig that observes a network it
  doesn't control. Refused until a target needs one.
- Roles by action instance (`inputs = [|s| s.send(a)]`), F0010 §7.
- The TypeScript driver emits the same `OWN` list; no testbed rig uses it yet.
