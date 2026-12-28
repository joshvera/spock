-module(failing_examples).

-include_lib("eunit/include/eunit.hrl").
-include("../../../include/spock.hrl").

-define(SPEC, "spec/stock_ledger.spock").

%% Intentionally failing EUnit tests to showcase Spock's failure reports.
%% Run with:
%%   rebar3 as failing eunit --module=failing_examples

divergence_buggy_cancel_test() ->
    ?SPOCK(?SPEC, <<"conserved">>, fun() ->
        L0 = ledger:new(2),
        L1 = ledger:reserve(L0),
        ledger:cancel_buggy(L1)
    end).

invariant_violation_lost_unit_test() ->
    ?SPOCK(?SPEC, <<"lost_unit">>, fun() ->
        L0 = ledger:new(2),
        L1 = ledger:reserve(L0),
        ledger:cancel_buggy(L1)
    end).

coverage_gate_partial_without_opt_out_test() ->
    ?SPOCK(?SPEC, <<"conserved">>, fun() ->
        L0 = ledger:new(2),
        ledger:reserve(L0)
    end).
