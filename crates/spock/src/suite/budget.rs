//! One worker budget for a whole suite (RFD0021): `--workers N` bounds the search and solver
//! workers of every model running at once, rather than each model taking every core.

use std::num::NonZeroUsize;

/// The total number of search/solver workers a suite may run at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorkerBudget {
    total: NonZeroUsize,
    automatic: bool,
}

impl WorkerBudget {
    /// `--workers N`, then `SPOCK_WORKERS`, then one per core.
    pub(crate) fn from_flag(workers: Option<u64>) -> Result<WorkerBudget, String> {
        // An explicit flag wins even if the unused environment setting is malformed.
        if let Some(workers) = workers {
            return Self::requested(workers);
        }
        match std::env::var("SPOCK_WORKERS") {
            Ok(value) => Self::from_environment(&value),
            Err(std::env::VarError::NotPresent) => Ok(WorkerBudget {
                total: std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN),
                automatic: true,
            }),
            Err(_) => {
                Err("SPOCK_WORKERS must be a positive integer; set it or pass --workers N"
                    .to_owned())
            }
        }
    }

    fn from_environment(value: &str) -> Result<WorkerBudget, String> {
        value.parse::<u64>().ok().and_then(|n| Self::requested(n).ok()).ok_or_else(||
            "SPOCK_WORKERS must be a positive integer that fits this platform; set it or pass --workers N".to_owned())
    }

    fn requested(workers: u64) -> Result<WorkerBudget, String> {
        usize::try_from(workers)
            .ok()
            .and_then(NonZeroUsize::new)
            .map(|total| WorkerBudget { total, automatic: false })
            .ok_or_else(|| {
                "--workers must be a positive integer that fits this platform".to_owned()
            })
    }

    #[cfg(test)]
    pub(crate) fn new(total: NonZeroUsize) -> WorkerBudget {
        WorkerBudget { total, automatic: false }
    }

    pub(crate) fn proof_workers(
        self,
        lane: NonZeroUsize,
        solver: spock_smt::Solver,
        program: &spock_ir::Program,
    ) -> usize {
        if self.automatic { solver.default_proof_workers(program, lane.get()) } else { lane.get() }
    }

    /// The share of each execution lane for `cases` cases: min(budget, cases) lanes whose
    /// shares add up to the budget, the first lanes taking one more worker each while the
    /// remainder lasts. No case: no lanes.
    pub(crate) fn lanes(self, cases: usize) -> Vec<NonZeroUsize> {
        let total = self.total.get();
        let lanes = total.min(cases);
        if lanes == 0 {
            return Vec::new();
        }
        let (base, extra) = (total / lanes, total % lanes);
        // `base >= 1` since `lanes <= total`.
        (0..lanes)
            .map(|lane| {
                NonZeroUsize::new(base + usize::from(lane < extra)).unwrap_or(NonZeroUsize::MIN)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shares(total: usize, cases: usize) -> Vec<usize> {
        let budget = WorkerBudget::new(NonZeroUsize::new(total).unwrap_or(NonZeroUsize::MIN));
        budget.lanes(cases).into_iter().map(NonZeroUsize::get).collect()
    }

    #[test]
    fn only_automatic_native_float_proofs_use_one_session() {
        use spock_smt::Solver;
        let total = NonZeroUsize::new(32).unwrap();
        let lane = NonZeroUsize::new(16).unwrap();
        let automatic = WorkerBudget { total, automatic: true };
        let mut program = spock_ir::Program::default();
        program.tys.push(spock_ir::Type::Int);
        assert_eq!(automatic.proof_workers(lane, Solver::Native, &program), 16);
        program.tys.push(spock_ir::Type::Float(spock_ir::float::FloatType::F64));
        assert_eq!(automatic.proof_workers(lane, Solver::Native, &program), 1);
        assert_eq!(automatic.proof_workers(lane, Solver::Z3, &program), 16);
        assert_eq!(automatic.proof_workers(lane, Solver::Cvc5, &program), 16);
        for requested in [
            WorkerBudget::from_flag(Some(32)).unwrap(),
            WorkerBudget::from_environment("32").unwrap(),
        ] {
            assert_eq!(requested.proof_workers(lane, Solver::Native, &program), 16);
        }
    }

    #[test]
    fn the_shares_add_up_to_the_budget_and_never_exceed_it() {
        for total in 1..=17 {
            for cases in 0..=20 {
                let lanes = shares(total, cases);
                assert_eq!(lanes.len(), total.min(cases), "{total} workers, {cases} cases");
                if cases > 0 {
                    assert_eq!(
                        lanes.iter().sum::<usize>(),
                        total,
                        "{total} workers, {cases} cases"
                    );
                }
                assert!(lanes.windows(2).all(|w| w[0] >= w[1] && w[0] - w[1] <= 1), "{lanes:?}");
            }
        }
    }

    #[test]
    fn one_model_gets_the_whole_budget_and_many_models_split_it() {
        assert_eq!(shares(8, 1), [8]);
        assert_eq!(shares(8, 3), [3, 3, 2]);
        assert_eq!(shares(2, 5), [1, 1]);
        assert_eq!(shares(4, 0), Vec::<usize>::new());
    }
}
