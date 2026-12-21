-module(ledger).

-export([new/1, reserve/1, cancel/1, cancel_buggy/1, snapshot/1]).

-type ledger() :: #{free := non_neg_integer(), held := non_neg_integer()}.

-spec new(non_neg_integer()) -> ledger().
new(InitialFree) ->
    L = #{free => InitialFree, held => 0},
    spock:emit_init(snapshot(L)),
    L.

-spec reserve(ledger()) -> ledger().
reserve(#{free := F, held := H}) when F > 0 ->
    L = #{free => F - 1, held => H + 1},
    spock:emit_step(<<"reserve">>, snapshot(L)),
    L.

-spec cancel(ledger()) -> ledger().
cancel(#{free := F, held := H}) when H > 0 ->
    L = #{free => F + 1, held => H - 1},
    spock:emit_step(<<"cancel">>, snapshot(L)),
    L.

%% Intentional bug: drops the returned credit on cancel.
-spec cancel_buggy(ledger()) -> ledger().
cancel_buggy(#{free := F, held := H}) when H > 0 ->
    L = #{free => F, held => H - 1},
    spock:emit_step(<<"cancel">>, snapshot(L)),
    L.

-spec snapshot(ledger()) -> map().
snapshot(#{free := F, held := H}) ->
    #{free => F, held => H}.
