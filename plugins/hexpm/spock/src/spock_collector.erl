%%%-------------------------------------------------------------------
%%% @doc Process-scoped trace collector with `:telemetry` integration
%%% and `$callers` / `:parent` async test isolation.
%%% @end
%%%-------------------------------------------------------------------
-module(spock_collector).

-export([
    start/1,
    finish/1,
    emit/2,
    emit/3,
    emit/4,
    push_init/2,
    push_step/4,
    handle_telemetry/4,
    find_collector/1,
    sanitize_state/1,
    sanitize_value/1
]).

-define(TABLE, spock_collectors).
-define(MAX_ANCESTOR_HOPS, 16).

-type handle() :: #{
    owner := pid(),
    collector := pid(),
    handler_id := term() | undefined,
    gen_event := {term(), term()} | undefined
}.

%% Start a process-scoped collector for the current test process.
%% Spawned unlinked (with a monitor on `Owner`) so callbacks like ExUnit's
%% `on_exit` can still read the collected trace after `Owner` terminates.
-spec start(map()) -> handle().
start(Opts) when is_map(Opts) ->
    ensure_table(),
    Owner = self(),
    InitLines =
        case maps:get(init, Opts, undefined) of
            InitMap when is_map(InitMap) -> [encode_state(InitMap)];
            _ -> []
        end,
    Collector = spawn(fun() ->
        OwnerMon = monitor(process, Owner),
        loop(InitLines, OwnerMon, false)
    end),
    put('$spock_collector', Collector),
    ets:insert(?TABLE, {Owner, Collector}),
    HandlerId = maybe_attach_telemetry(Collector, Opts),
    GenEventRef = maybe_attach_gen_event(Collector, Opts),
    #{
        owner => Owner,
        collector => Collector,
        handler_id => HandlerId,
        gen_event => GenEventRef
    }.

%% Detach telemetry / gen_event, unregister the collector, and return collected lines
%% in chronological order. If the owning test crashed and terminated the
%% collector process, returns `aborted` immediately.
-spec finish(handle()) -> [binary()] | aborted.
finish(#{owner := Owner, collector := Collector, handler_id := HandlerId} = Handle) ->
    maybe_detach_telemetry(HandlerId),
    maybe_detach_gen_event(maps:get(gen_event, Handle, undefined)),
    erase('$spock_collector'),
    try ets:delete(?TABLE, Owner) catch _:_ -> ok end,
    MRef = monitor(process, Collector),
    Ref = make_ref(),
    Collector ! {finish, self(), Ref},
    receive
        {spock_lines, Ref, Lines} ->
            demonitor(MRef, [flush]),
            Lines;
        {'DOWN', MRef, process, Collector, _Reason} ->
            aborted
    after 5000 ->
        demonitor(MRef, [flush]),
        exit(Collector, kill),
        []
    end.

%% Direct collector push helpers (used by `spock_gen_event` and internal bridges).
-spec push_init(pid(), map()) -> ok.
push_init(Collector, State) when is_pid(Collector), is_map(State) ->
    push(Collector, encode_state(State)).

-spec push_step(pid(), binary() | string() | atom(), [term()] | undefined, map()) -> ok.
push_step(Collector, Action, Args, State) when is_pid(Collector), is_map(State) ->
    push(Collector, encode_step(to_bin(Action), Args, State)).

%% Emit a trace observation from production or test code.
%% When the `:telemetry` application is running, emits via `telemetry:execute/3`
%% (so both normal telemetry consumers and Spock's scoped collector see it).
%% Otherwise delivers directly to any active scoped collector (no-op in prod).
-spec emit(init | observe, map()) -> ok.
emit(Kind, State) when (Kind =:= init orelse Kind =:= observe) andalso is_map(State) ->
    case telemetry_running() of
        true ->
            telemetry:execute([spock, Kind], #{}, State),
            ok;
        false ->
            deliver_local(Kind, undefined, undefined, State)
    end.

-spec emit(step, binary() | string() | atom(), map()) -> ok.
emit(step, Action, State) when is_map(State) ->
    emit(step, Action, undefined, State).

-spec emit(step, binary() | string() | atom(), [term()] | undefined, map()) -> ok.
emit(step, Action, Args, State) when is_map(State) ->
    ActionBin = to_bin(Action),
    case telemetry_running() of
        true ->
            Meta0 = #{action => ActionBin, state => State},
            Meta =
                case Args of
                    undefined -> Meta0;
                    List when is_list(List) -> Meta0#{args => List}
                end,
            telemetry:execute([spock, step], #{}, Meta),
            ok;
        false ->
            deliver_local(step, ActionBin, Args, State)
    end.

%% Telemetry handler callback. Runs synchronously in the emitting process,
%% so `self()` and `$callers` / `parent` identify the owning async test.
-spec handle_telemetry([atom()], map(), map(), map()) -> ok.
handle_telemetry(Event, Measurements, Metadata, #{collector := Collector} = Config) ->
    case find_collector(self()) of
        {ok, Collector} ->
            case map_event(Event, Measurements, Metadata, Config) of
                ignore ->
                    ok;
                {init, State} when is_map(State) ->
                    push(Collector, encode_state(State));
                {start, State} when is_map(State) ->
                    Collector ! {push_start, State},
                    ok;
                {observe, State} when is_map(State) ->
                    push(Collector, encode_state(State));
                {step, Action, State} when is_map(State) ->
                    push(Collector, encode_step(to_bin(Action), undefined, State));
                {step, Action, Args, State} when is_map(State) ->
                    push(Collector, encode_step(to_bin(Action), Args, State))
            end;
        _ ->
            ok
    end.

%% Resolve the owning test's collector PID for `Pid` by checking:
%% 1. `Pid`'s own process dictionary (`$spock_collector`) or ETS entry
%% 2. OTP `$callers` chain (Task, GenServer.start_link, start_supervised!, etc.)
%% 3. OTP 25+ `process_info(P, parent)` ancestor chain
-spec find_collector(pid()) -> {ok, pid()} | none.
find_collector(Pid) when Pid =:= self() ->
    case get('$spock_collector') of
        Collector when is_pid(Collector) ->
            {ok, Collector};
        _ ->
            find_in_ancestors(Pid)
    end;
find_collector(Pid) ->
    find_in_ancestors(Pid).

%%====================================================================
%% Internal Helpers
%%====================================================================

ensure_table() ->
    case ets:whereis(?TABLE) of
        undefined ->
            try
                ets:new(?TABLE, [named_table, public, set, {read_concurrency, true}])
            catch
                error:badarg -> ok
            end;
        _ ->
            ok
    end.

loop(Acc, OwnerMon, OwnerDown) ->
    Timeout =
        case OwnerDown of
            true -> 60000;
            false -> infinity
        end,
    receive
        {push, Line} ->
            loop([Line | Acc], OwnerMon, OwnerDown);
        {push_start, State} ->
            %% Treat `:start` (e.g. `:telemetry.span` or `connection:start`) as `:init`
            %% when it is the very first observation in the trace; otherwise as a step.
            Line =
                case Acc of
                    [] -> encode_state(State);
                    _ -> encode_step(<<"start">>, undefined, State)
                end,
            loop([Line | Acc], OwnerMon, OwnerDown);
        {finish, From, Ref} ->
            demonitor(OwnerMon, [flush]),
            From ! {spock_lines, Ref, lists:reverse(Acc)},
            ok;
        {'DOWN', OwnerMon, process, _Owner, _Reason} ->
            loop(Acc, OwnerMon, true)
    after Timeout ->
        ok
    end.

push(Collector, Line) ->
    Collector ! {push, Line},
    ok.

deliver_local(Kind, Action, Args, State) ->
    case find_collector(self()) of
        {ok, Collector} ->
            Line =
                case Kind of
                    init -> encode_state(State);
                    observe -> encode_state(State);
                    step -> encode_step(Action, Args, State)
                end,
            push(Collector, Line);
        none ->
            ok
    end.

find_in_ancestors(Pid) ->
    case ets:whereis(?TABLE) of
        undefined ->
            none;
        _ ->
            case lookup_pid(Pid) of
                {ok, C} ->
                    {ok, C};
                none ->
                    Callers = get_callers(Pid),
                    case lookup_list(Callers) of
                        {ok, C} -> {ok, C};
                        none -> walk_parents(Pid, ?MAX_ANCESTOR_HOPS)
                    end
            end
    end.

lookup_pid(Pid) ->
    case ets:lookup(?TABLE, Pid) of
        [{_, Collector}] -> {ok, Collector};
        [] -> none
    end.

lookup_list([]) ->
    none;
lookup_list([P | Rest]) ->
    case lookup_pid(P) of
        {ok, C} -> {ok, C};
        none -> lookup_list(Rest)
    end.

get_callers(Pid) when Pid =:= self() ->
    case get('$callers') of
        List when is_list(List) -> List;
        _ -> []
    end;
get_callers(Pid) ->
    case erlang:process_info(Pid, dictionary) of
        {dictionary, Dict} ->
            case lists:keyfind('$callers', 1, Dict) of
                {'$callers', List} when is_list(List) -> List;
                _ -> []
            end;
        _ ->
            []
    end.

walk_parents(_Pid, 0) ->
    none;
walk_parents(Pid, Hops) ->
    case erlang:process_info(Pid, parent) of
        {parent, Parent} when is_pid(Parent) ->
            case lookup_pid(Parent) of
                {ok, C} ->
                    {ok, C};
                none ->
                    case lookup_list(get_callers(Parent)) of
                        {ok, C} -> {ok, C};
                        none -> walk_parents(Parent, Hops - 1)
                    end
            end;
        _ ->
            none
    end.

telemetry_running() ->
    (whereis(telemetry_handler_table) =/= undefined orelse
        ets:whereis(telemetry_handler_table) =/= undefined) andalso
        code:ensure_loaded(telemetry) =:= {module, telemetry}.

maybe_attach_telemetry(Collector, Opts) ->
    case telemetry_running() of
        false ->
            undefined;
        true ->
            Events = resolve_events(Opts),
            HandlerId = {spock_collector, Collector, make_ref()},
            Config = #{
                collector => Collector,
                mapper => maps:get(map, Opts, undefined),
                fields => maps:get(fields, Opts, true)
            },
            ok = telemetry:attach_many(HandlerId, Events, fun ?MODULE:handle_telemetry/4, Config),
            HandlerId
    end.

maybe_detach_telemetry(undefined) ->
    ok;
maybe_detach_telemetry(HandlerId) ->
    case telemetry_running() of
        true ->
            _ = telemetry:detach(HandlerId),
            ok;
        false ->
            ok
    end.

maybe_attach_gen_event(Collector, Opts) ->
    case maps:get(gen_event, Opts, undefined) of
        undefined ->
            undefined;
        Mgr ->
            Handler = {spock_gen_event, make_ref()},
            ok = gen_event:add_handler(Mgr, Handler, #{collector => Collector}),
            {Mgr, Handler}
    end.

maybe_detach_gen_event(undefined) ->
    ok;
maybe_detach_gen_event({Mgr, Handler}) ->
    try
        _ = gen_event:delete_handler(Mgr, Handler, spock_finish),
        ok
    catch
        _:_ -> ok
    end.

resolve_events(Opts) ->
    Builtins = [[spock, init], [spock, step], [spock, observe]],
    Extra =
        case maps:get(telemetry, Opts, undefined) of
            Events when is_list(Events), Events =/= [] ->
                case hd(Events) of
                    First when is_list(First) -> Events;
                    Atom when is_atom(Atom) -> [[Atom, init], [Atom, step], [Atom, observe]]
                end;
            Prefix when is_atom(Prefix), Prefix =/= undefined ->
                [[Prefix, init], [Prefix, step], [Prefix, observe]];
            _ ->
                Prefix = maps:get(telemetry_prefix, Opts, [spock]),
                PrefixList =
                    case Prefix of
                        A when is_atom(A) -> [A];
                        L when is_list(L) -> L
                    end,
                [PrefixList ++ [init], PrefixList ++ [step], PrefixList ++ [observe]]
        end,
    lists:usort(Builtins ++ Extra).

map_event([spock, Kind], _Measurements, Metadata, Config)
  when Kind =:= init; Kind =:= step; Kind =:= observe ->
    default_map_event([spock, Kind], Metadata, Config);
map_event(Event, Measurements, Metadata, #{mapper := Mapper}) when is_function(Mapper, 3) ->
    Mapper(Event, Measurements, Metadata);
map_event(Event, _Measurements, Metadata, Config) ->
    default_map_event(Event, Metadata, Config).

default_map_event(Event, Metadata, Config) ->
    ActionOnly = maps:get(fields, Config, true) =:= false,
    case lists:last(Event) of
        init ->
            State = state_or_empty(ActionOnly, extract_state(Metadata)),
            {init, State};
        start ->
            State = state_or_empty(ActionOnly, extract_state(Metadata)),
            {start, State};
        observe ->
            State = state_or_empty(ActionOnly, extract_state(Metadata)),
            {observe, State};
        step ->
            Action = get_key(action, <<"action">>, Metadata),
            State = state_or_empty(ActionOnly, extract_step_state(Metadata)),
            Args = get_key(args, <<"args">>, Metadata),
            case Action of
                undefined -> {observe, State};
                _ -> {step, Action, Args, State}
            end;
        ActionAtom when is_atom(ActionAtom) ->
            State = state_or_empty(ActionOnly, extract_state(Metadata)),
            Args = get_key(args, <<"args">>, Metadata),
            {step, ActionAtom, Args, State}
    end.

state_or_empty(true, _State) -> #{};
state_or_empty(false, State) -> State.

extract_state(Metadata) ->
    case get_key(state, <<"state">>, Metadata) of
        S when is_map(S) -> sanitize_top_state(S);
        _ -> sanitize_top_state(Metadata)
    end.

extract_step_state(Metadata) ->
    case get_key(state, <<"state">>, Metadata) of
        S when is_map(S) ->
            sanitize_top_state(S);
        _ ->
            Clean = maps:without([action, <<"action">>, args, <<"args">>], Metadata),
            sanitize_top_state(Clean)
    end.

%% Sanitize a state map so raw `:telemetry` metadata (containing PIDs, refs,
%% functions, or nested Elixir structs like `%Oban.Config{}` / `%Plug.Conn{}`)
%% never crashes JSON encoding. Non-JSON-encodable fields are safely dropped.
-spec sanitize_state(map()) -> map().
sanitize_state(Map) ->
    sanitize_top_state(Map).

sanitize_top_state(#{'__struct__' := _} = Map) ->
    sanitize_map(maps:remove('__struct__', Map));
sanitize_top_state(Map) when is_map(Map) ->
    sanitize_map(Map);
sanitize_top_state(_) ->
    #{}.

sanitize_map(Map) ->
    maps:fold(
        fun(K, V, Acc) ->
            case sanitize_key(K) of
                {ok, KeyBin} ->
                    case sanitize_value(V) of
                        {ok, CleanV} -> Acc#{KeyBin => CleanV};
                        skip -> Acc
                    end;
                skip ->
                    Acc
            end
        end,
        #{},
        Map
    ).

sanitize_key(K) when is_binary(K) -> {ok, K};
sanitize_key(K) when is_atom(K) -> {ok, atom_to_binary(K, utf8)};
sanitize_key(_) -> skip.

sanitize_value(null) -> {ok, null};
sanitize_value(nil) -> {ok, null};
sanitize_value(V) when is_boolean(V) -> {ok, V};
sanitize_value(V) when is_integer(V) -> {ok, V};
sanitize_value(V) when is_float(V) -> {ok, V};
sanitize_value(V) when is_binary(V) ->
    case unicode:characters_to_binary(V) of
        Bin when is_binary(Bin) -> {ok, Bin};
        _ -> skip
    end;
sanitize_value(V) when is_atom(V) -> {ok, atom_to_binary(V, utf8)};
sanitize_value(#{'__struct__' := _}) ->
    %% Nested structs (e.g. %Oban.Config{}, %Plug.Conn{}, %Socket{}) are runtime
    %% framework objects, not JSON primitives — drop them cleanly.
    skip;
sanitize_value(V) when is_map(V) -> {ok, sanitize_map(V)};
sanitize_value(V) when is_list(V) ->
    sanitize_list(V, []);
sanitize_value(_) ->
    %% Drop pids, refs, ports, functions, tuples
    skip.

sanitize_list([], Acc) ->
    {ok, lists:reverse(Acc)};
sanitize_list([H | T], Acc) ->
    case sanitize_value(H) of
        {ok, CleanH} -> sanitize_list(T, [CleanH | Acc]);
        skip -> skip
    end.

get_key(AtomKey, BinKey, Map) ->
    case maps:find(AtomKey, Map) of
        {ok, Val} ->
            Val;
        error ->
            maps:get(BinKey, Map, undefined)
    end.

encode_state(State) ->
    iolist_to_binary(json:encode(#{<<"state">> => sanitize_top_state(State)})).

encode_step(ActionBin, undefined, State) ->
    iolist_to_binary(json:encode(#{
        <<"action">> => ActionBin,
        <<"state">> => sanitize_top_state(State)
    }));
encode_step(ActionBin, Args, State) ->
    CleanArgs =
        case sanitize_value(Args) of
            {ok, L} when is_list(L) -> L;
            _ -> []
        end,
    iolist_to_binary(json:encode(#{
        <<"action">> => ActionBin,
        <<"args">> => CleanArgs,
        <<"state">> => sanitize_top_state(State)
    })).

to_bin(B) when is_binary(B) -> B;
to_bin(A) when is_atom(A) -> atom_to_binary(A, utf8);
to_bin(S) when is_list(S) -> unicode:characters_to_binary(S).
