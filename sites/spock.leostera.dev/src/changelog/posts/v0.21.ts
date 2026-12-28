import type { ReleasePost } from '../types.ts';

export const V0_21: ReleasePost = {
  slug: 'v0.21',
  version: '0.21.0',
  tag: 'v0.21.0',
  prevTag: 'v0.20.0',
  date: '2026-12-28',
  dateLabel: 'Dec. 28, 2026',
  title: 'Who broke the contract?',
  summary:
    'A payment can leave every balance nonnegative and still charge the wrong amount. Spock now checks what each call promises and shows you where it went wrong.',
  ogImage: 'https://spock.leostera.dev/og/v0.21.png',
  intro: [
    'You have two credits. You spend one. Your balance is still two. The balance is nonnegative, so the invariant passes. The payment is wrong.',
    'In Spock 0.21.0, you can state the rule at the call itself. A precondition says what the caller owes the function. A postcondition says what the function owes the caller. Spock can give you a concrete failing call or prove the rule for every allowed input.',
    'If you already have Spock 0.19 or later, run `spock upgrade`. For a fresh install, use the command below.',
  ],
  installCmd: 'curl -fsSL https://spock.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'debit',
      heading: 'Catch the missing debit',
      blocks: [
        {
          kind: 'p',
          text: 'The type `Balance` rules out negative values. The function `debit` needs one more rule. Its return value must be exactly the old balance minus the amount spent. Here is a deliberately broken implementation.',
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Save as account.spock',
          code: `type Balance = Int where self >= 0;

fn debit(b: Balance, n: Int) -> Balance
    requires n > 0 && n <= b
    ensures result == b - n
{ b }

struct Account { balance: Balance }
impl Account {
    action init() -> Account { Account { balance: 2 } }

    action pay(self, n: Int) -> Account
        requires n > 0
        ensures result.balance == self.balance - n
    {
        require self.balance >= n;
        Account { balance: debit(self.balance, n) }
    }

    action next(self) -> Account { self.pay(1) }
}
model payments {
    init = Account::init;
    next = Account::next;
    deadlock = false;
}`,
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: '$ spock check account.spock',
        },
        {
          kind: 'p',
          text: 'The first call to `debit(2, 1)` returns `2`. Spock points to the failed `ensures` clause and shows the inputs, the returned value and the path to the call. Change the body from `{ b }` to `{ b - n }` and run all three checks.',
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: `$ spock check account.spock
$ spock check account.spock --symbolic --depth 4
$ spock prove account.spock`,
        },
        {
          kind: 'p',
          text: 'The explicit checker visits three balances, 2, 1 and 0. The symbolic checker covers calls within the chosen depth. The prover checks the function on all inputs satisfying its preconditions, even if the model never calls it with those values. By default, it also checks that at least one such input exists. An impossible precondition can no longer stand in for a proof.',
        },
        {
          kind: 'callout',
          title: 'One letter changes the behavior',
          text: 'At zero balance, `pay(1)` satisfies `requires n > 0`. The guard `require self.balance >= n` then disables the step. Calling `pay(0)` violates the precondition before the guard runs. Each possible return from an enabled action gets its own postcondition check.',
        },
        {
          kind: 'p',
          text: 'Refinements follow nested records, collections and the active variant payload. Models with contracts run on the CPU, even when you request the GPU. Recursive functions and random actions still have [symbolic checking limits](https://github.com/leostera/spock/blob/v0.21.0/docs/rfds/RFD0009-contracts-and-proofs.md).',
        },
      ],
    },
    {
      id: 'traces',
      heading: 'Replay what actually happened',
      blocks: [
        {
          kind: 'p',
          text: 'A test driver can refuse a step. Spock now checks that the refusal left the state unchanged, and keeps refused and unsupported calls out of the smaller counterexample it produces. Replaying one seed also isolates its coverage choices from earlier runs.',
        },
        {
          kind: 'bullets',
          items: [
            'Use `check = false;` for a model you keep solely to validate recorded traces. Suite reports list it as skipped and exclude it from the pass count.',
            'Use `spock check account.spock --max-seconds 5` to give each explicit search a time budget. A search that reaches the limit reports an error. The symbolic checker has a separate per-query `--timeout`.',
            'The C++ recorder can capture observations without an action name and mark a trace complete.',
          ],
        },
      ],
    },
    {
      id: 'temporal',
      heading: 'Can the failing path continue?',
      blocks: [
        {
          kind: 'p',
          text: 'A short path can look like a counterexample even when no execution continuing from it can satisfy the model’s fairness rules. Spock now checks for a fair continuation when deciding prefix guarantees. If bounded symbolic checking cannot establish the required continuation, it reports an inconclusive result.',
        },
        {
          kind: 'p',
          text: 'The TLA+ importer now preserves the fairness subscript and keeps `EXCEPT` updates inside the original function domain. Re-import affected specifications to pick up these changes. The [Lean proof guide](https://github.com/leostera/spock/tree/v0.21.0/formal/TypedTLA) spells out each formal model’s assumptions and the work still needed to connect it to Rust execution.',
        },
      ],
    },
    {
      id: 'performance',
      heading: 'Spend less time looking up states',
      blocks: [
        {
          kind: 'p',
          text: 'On x86-64, Spock fetches likely matches while processing earlier states in a batch. We measured the change in isolation on a shared Threadripper 2990WX with four workers and caching off. Each row shows median wall time across four alternating pairs. The verdict, state counts and search depth agreed in every pair.',
        },
        {
          kind: 'table',
          headers: ['Model', 'Distinct states', 'Before prefetch', 'After prefetch'],
          numericCols: [1, 2, 3],
          rows: [
            ['Slush · medium', '9,886,336', '10.41 s', '8.55 s'],
            ['Boulanger · three_procs', '7,866,982', '8.90 s', '7.50 s'],
          ],
        },
        {
          kind: 'p',
          text: 'On Metal, a search that outgrows its first table now keeps completed breadth-first levels. On the duplicate-heavy `dup_wide` model, median process time fell from 161.5 ms to 113.5 ms across eight warm pairs on an M1 Ultra. Both versions found 278,528 distinct states. The [GPU measurements](https://github.com/leostera/spock/blob/v0.21.0/docs/rfds/RFD0010-gpu-model-checking.md) include the runs and their limits.',
        },
      ],
    },
    {
      id: 'thanks',
      heading: 'Thanks to the people who reported these cases',
      blocks: [
        {
          kind: 'p',
          text: 'Thanks to [Josh Vera](https://github.com/joshvera) for trace and liveness cases, [Robert Penner](https://github.com/robertpenner) for floating-point and proof questions, and [HIIKA](https://github.com/HIIKA) for the [revoked delegation example](https://github.com/leostera/spock/blob/v0.21.0/examples/revoked_delegation.spock). [Pablo Seibelt](https://github.com/sicarul) and Claude reported seven workflow and replay issues. [Tomás Senart](https://github.com/tsenart) and [Perfloop Agent](https://github.com/perfloop-agent) reported the x86-64 prefetch opportunity and a signed ordering bug.',
        },
      ],
    },
  ],
};
