-module(ledger_tests).

-include_lib("eunit/include/eunit.hrl").
-include("../../../include/spock.hrl").

-define(SPEC, "spec/stock_ledger.spock").

reserve_and_cancel_conforms_test() ->
    ?SPOCK(?SPEC, <<"conserved">>, fun() ->
        L0 = ledger:new(2),
        L1 = ledger:reserve(L0),
        ledger:cancel(L1)
    end).

partial_run_passes_only_when_opted_in_test() ->
    ?SPOCK(?SPEC, <<"conserved">>, #{partial => true}, fun() ->
        L0 = ledger:new(2),
        ledger:reserve(L0)
    end).

dropped_credit_bug_is_caught_at_line_3_test() ->
    ?assertError(
        {spock_conformance_error, _, #{
            exit_code := 14,
            outcome := #{<<"kind">> := <<"diverges">>, <<"line">> := 3}
        }},
        ?SPOCK(?SPEC, <<"conserved">>, fun() ->
            L0 = ledger:new(2),
            L1 = ledger:reserve(L0),
            ledger:cancel_buggy(L1)
        end)
    ).
