%% A small implementation, independent of Spock and its observations.
-module(warehouse).
-export([new/1, reserve/1, cancel/1, snapshot/1]).
-export_type([ledger/0]).

-record(ledger, {free = 2, held = 0, cancellation}).
-opaque ledger() :: #ledger{free :: non_neg_integer(), held :: non_neg_integer(),
                           cancellation :: return_unit | drop_credit}.

-spec new(return_unit | drop_credit) -> ledger().
new(Cancellation) when Cancellation =:= return_unit; Cancellation =:= drop_credit ->
    #ledger{cancellation = Cancellation}.

-spec reserve(ledger()) -> ledger().
reserve(L = #ledger{free = Free, held = Held}) when Free > 0 ->
    L#ledger{free = Free - 1, held = Held + 1};
reserve(_) ->
    error(no_free_units).

-spec cancel(ledger()) -> ledger().
cancel(L = #ledger{free = Free, held = Held, cancellation = Mode}) when Held > 0 ->
    %% Fault injection: the buggy branch forgets to credit the returned unit.
    Credit = case Mode of return_unit -> 1; drop_credit -> 0 end,
    L#ledger{free = Free + Credit, held = Held - 1};
cancel(_) ->
    error(no_held_units).

-spec snapshot(ledger()) -> #{free := non_neg_integer(), held := non_neg_integer()}.
snapshot(#ledger{free = Free, held = Held}) ->
    #{free => Free, held => Held}.
