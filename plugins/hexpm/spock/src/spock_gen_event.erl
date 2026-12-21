%%%-------------------------------------------------------------------
%%% @doc Optional `gen_event` bridge for classic Erlang event buses
%%% (e.g. RabbitMQ's `rabbit_event`).
%%%
%%% Supports events shaped as:
%%% - `{event, Type, Props, _Ref, _Ts}` (RabbitMQ `#event{}` record)
%%% - `{Type, MapOrProplist}`
%%% - `Type` (atom, action-only)
%%% @end
%%%-------------------------------------------------------------------
-module(spock_gen_event).
-behaviour(gen_event).

-export([
    init/1,
    handle_event/2,
    handle_call/2,
    handle_info/2,
    terminate/2,
    code_change/3
]).

init(#{collector := _Collector} = State) ->
    {ok, State}.

handle_event(Event, #{collector := Collector} = State) ->
    case normalize(Event) of
        ignore ->
            ok;
        {init, Map} ->
            spock_collector:push_init(Collector, Map);
        {step, Action, Map} ->
            spock_collector:push_step(Collector, Action, undefined, Map)
    end,
    {ok, State}.

handle_call(_Request, State) ->
    {ok, ok, State}.

handle_info(_Info, State) ->
    {ok, State}.

terminate(_Arg, _State) ->
    ok.

code_change(_OldVsn, State, _Extra) ->
    {ok, State}.

normalize({event, Type, Props, _Ref, _Ts}) when is_atom(Type) ->
    {step, Type, props_to_map(Props)};
normalize({init, Props}) ->
    {init, props_to_map(Props)};
normalize({Type, Props}) when is_atom(Type); is_binary(Type) ->
    {step, Type, props_to_map(Props)};
normalize(Type) when is_atom(Type) ->
    {step, Type, #{}};
normalize(_) ->
    ignore.

props_to_map(Map) when is_map(Map) ->
    Map;
props_to_map(List) when is_list(List) ->
    lists:foldl(
        fun
            ({K, V}, Acc) when is_atom(K); is_binary(K) -> Acc#{K => V};
            (_, Acc) -> Acc
        end,
        #{},
        List
    );
props_to_map(_) ->
    #{}.
