-module(warehouse_tests).
-include_lib("eunit/include/eunit.hrl").

%% Every invocation allocates its own ledger and immutable observations.
%% Setting LEDGER_CANCEL=drop_credit deliberately makes this positive test red.
observed_run_conforms_test() ->
    Mode = case os:getenv("LEDGER_CANCEL", "return_unit") of
        "return_unit" -> return_unit;
        "drop_credit" -> drop_credit
    end,
    assert_matches(check(observe(Mode))).

dropped_credit_is_rejected_test() ->
    Result = check(observe(drop_credit)),
    ?assertMatch(#{status := 14, report := #{
        <<"states">> := 3, <<"matched">> := 2,
        <<"outcome">> := #{<<"kind">> := <<"diverges">>, <<"line">> := 3}
    }}, Result).

repair_uses_a_fresh_attempt_test() ->
    %% The failed attempt is not extended or re-used by the repair.
    ?assertMatch(#{status := 14}, check(observe(drop_credit))),
    assert_matches(check(observe(return_unit))).

checker_error_is_not_a_divergence_test() ->
    Result = spock_trace:check(os:getenv("SPOCK_BIN"),
        "missing-spec.spock", "conserved", observe(return_unit)),
    ?assertMatch(#{status := 150, report := #{
        <<"outcome">> := #{<<"kind">> := <<"error">>}
    }}, Result).

expect_does_not_hide_bad_observation_test() ->
    %% The copied model declares expect=invariant for lost_unit. Trace still
    %% returns an invariant failure; this is not an application conformance pass.
    Result = spock_trace:check(os:getenv("SPOCK_BIN"),
        "stock_ledger.spock", "lost_unit", observe(drop_credit)),
    ?assertMatch(#{status := 12, report := #{
        <<"outcome">> := #{<<"kind">> := <<"invariant">>,
            <<"name">> := <<"State::conservation">>, <<"line">> := 3}
    }}, Result).

observe(Mode) ->
    Initial = warehouse:new(Mode),
    InitialObservation = #{state => warehouse:snapshot(Initial)},
    Reserved = warehouse:reserve(Initial),
    ReserveObservation = #{action => reserve, args => [],
                           state => warehouse:snapshot(Reserved)},
    Cancelled = warehouse:cancel(Reserved),
    CancelObservation = #{action => cancel, args => [],
                          state => warehouse:snapshot(Cancelled)},
    [InitialObservation, ReserveObservation, CancelObservation].

check(Records) ->
    spock_trace:check(os:getenv("SPOCK_BIN"), "stock_ledger.spock", "conserved", Records).

assert_matches(Result) ->
    ?assertMatch(#{status := 0, report := #{
        <<"states">> := 3, <<"matched">> := 3,
        <<"outcome">> := #{<<"kind">> := <<"matches">>}
    }}, Result).
