%%%-------------------------------------------------------------------
%%% @doc Shared BEAM core for `spock trace` conformance (Erlang, Elixir, Gleam).
%%%
%%% Supports:
%%% <ul>
%%%   <li>Scoped test expectations via `expect/3,4` and the `?SPOCK` macro
%%%       with strict coverage defaults (`require_all_actions => true`,
%%%       `require_all_fields => true`, `max_stutters => 0`).</li>
%%%   <li>Automatic `:telemetry` integration (when `telemetry` is running)
%%%       with `$callers` / `parent` async test isolation.</li>
%%%   <li>Direct `emit_init/1`, `emit_step/2,3`, `emit_observe/1` helpers
%%%       that bridge to `:telemetry` or the active scoped collector.</li>
%%%   <li>Explicit immutable `Trace` builder (`new/0,1`, `init/2`, `step/3,4`,
%%%       `observe/2`, `check/2,3`, `assert_conforms/2,3`).</li>
%%% </ul>
%%% @end
%%%-------------------------------------------------------------------
-module(spock).

-export([
    expect/3,
    expect/4,
    drive/1,
    drive/2,
    start_collector/0,
    start_collector/1,
    finish_collector/1,
    emit_init/1,
    emit_step/2,
    emit_step/3,
    emit_observe/1,
    new/0,
    new/1,
    init/2,
    step/3,
    step/4,
    observe/2,
    length/1,
    to_ndjson/1,
    find_binary/0,
    find_binary/1,
    check/2,
    check/3,
    assert_conforms/2,
    assert_conforms/3,
    matches/1,
    summary/1
]).

-export_type([trace/0, options/0, report/0]).

-opaque trace() :: {spock_trace, [binary()]}.

-type options() :: #{
    model => binary() | string() | atom(),
    root => binary() | string(),
    spock_bin => binary() | string(),
    max_states => pos_integer(),
    timeout => pos_integer(),
    daemon => boolean(),
    socket => binary() | string(),
    partial => boolean(),
    require_all_actions => boolean(),
    require_actions => [binary() | string()],
    require_all_fields => boolean(),
    require_fields => [binary() | string()],
    max_stutters => non_neg_integer() | undefined,
    init => map(),
    fields => boolean(),
    actions => boolean(),
    gen_event => gen_event:emgr_ref(),
    print_error => boolean(),
    telemetry => atom() | [atom()] | [[atom()]],
    telemetry_prefix => atom() | [atom()],
    map => fun(([atom()], map(), map()) -> term())
}.

-type report() :: map().

%%====================================================================
%% Scoped Expectations (`?SPOCK` / `expect/3,4`)
%%====================================================================

-spec expect(string() | binary(), binary() | string() | atom(), fun(() -> term())) -> report().
expect(Spec, Model, Fun) when is_function(Fun, 0) ->
    expect(Spec, Model, #{}, Fun).

-spec expect(string() | binary(), binary() | string() | atom(), options(), fun(() -> term())) ->
    report().
expect(Spec, Model, Opts, Fun) when is_map(Opts), is_function(Fun, 0) ->
    FullOpts =
        case Model of
            undefined -> Opts;
            nil -> Opts;
            _ -> Opts#{model => Model}
        end,
    Handle = spock_collector:start(FullOpts),
    Lines =
        try
            _ = Fun(),
            spock_collector:finish(Handle)
        catch
            Class:Reason:Stack ->
                _ = spock_collector:finish(Handle),
                erlang:raise(Class, Reason, Stack)
        end,
    Ndjson = iolist_to_binary([[L, $\n] || L <- Lines]),
    assert_conforms(Ndjson, Spec, FullOpts).

%% Low-level lifecycle hooks used by ExUnit / Common Test / Gleam adapters.
-spec start_collector() -> map().
start_collector() ->
    spock_collector:start(#{}).

-spec start_collector(map()) -> map().
start_collector(Opts) ->
    spock_collector:start(Opts).

-spec finish_collector(map()) -> binary() | aborted.
finish_collector(Handle) ->
    case spock_collector:finish(Handle) of
        aborted -> aborted;
        Lines -> iolist_to_binary([[L, $\n] || L <- Lines])
    end.

%%====================================================================
%% Model-Driven Testing (`spock test` / `spock trace drive`)
%%====================================================================

-spec drive(spock_drive:callbacks()) -> ok.
drive(Callbacks) ->
    spock_drive:run(Callbacks).

-spec drive(spock_drive:callbacks(), spock_drive:options()) -> ok.
drive(Callbacks, Opts) ->
    spock_drive:run(Callbacks, Opts).

%%====================================================================
%% Production / Scoped Emission API
%%====================================================================

-spec emit_init(map()) -> ok.
emit_init(State) when is_map(State) ->
    spock_collector:emit(init, State).

-spec emit_step(binary() | string() | atom(), map()) -> ok.
emit_step(Action, State) when is_map(State) ->
    spock_collector:emit(step, Action, State).

-spec emit_step(binary() | string() | atom(), [term()], map()) -> ok.
emit_step(Action, Args, State) when is_list(Args), is_map(State) ->
    spock_collector:emit(step, Action, Args, State).

-spec emit_observe(map()) -> ok.
emit_observe(State) when is_map(State) ->
    spock_collector:emit(observe, State).

%%====================================================================
%% Explicit Immutable Trace Builder
%%====================================================================

-spec new() -> trace().
new() ->
    {spock_trace, []}.

-spec new(map()) -> trace().
new(InitialState) when is_map(InitialState) ->
    init(new(), InitialState).

-spec init(trace(), map()) -> trace().
init({spock_trace, []}, State) when is_map(State) ->
    {spock_trace, [iolist_to_binary(json:encode(#{<<"state">> => spock_collector:sanitize_state(State)}))]};
init({spock_trace, _}, _) ->
    error({badarg, "spock:init/2 must be called before any step or observe"}).

-spec step(trace(), binary() | string() | atom(), map()) -> trace().
step(Trace, Action, State) ->
    step(Trace, Action, State, undefined).

-spec step(trace(), binary() | string() | atom(), map(), [term()] | undefined) -> trace().
step({spock_trace, Lines}, Action, State, Args) when is_map(State) ->
    ActionBin = to_bin(Action),
    case ActionBin of
        <<>> -> error({badarg, "action name must not be empty"});
        _ -> ok
    end,
    CleanState = spock_collector:sanitize_state(State),
    Rec =
        case Args of
            undefined ->
                #{<<"action">> => ActionBin, <<"state">> => CleanState};
            List when is_list(List) ->
                CleanArgs =
                    case spock_collector:sanitize_value(List) of
                        {ok, Sanitized} when is_list(Sanitized) -> Sanitized;
                        _ -> []
                    end,
                #{<<"action">> => ActionBin, <<"args">> => CleanArgs, <<"state">> => CleanState};
            _ ->
                error({badarg, "args must be a list or undefined"})
        end,
    {spock_trace, [iolist_to_binary(json:encode(Rec)) | Lines]}.

-spec observe(trace(), map()) -> trace().
observe({spock_trace, Lines}, State) when is_map(State) ->
    {spock_trace, [iolist_to_binary(json:encode(#{<<"state">> => spock_collector:sanitize_state(State)})) | Lines]}.

-spec length(trace()) -> non_neg_integer().
length({spock_trace, Lines}) ->
    erlang:length(Lines).

-spec to_ndjson(trace()) -> binary().
to_ndjson({spock_trace, []}) ->
    <<>>;
to_ndjson({spock_trace, Lines}) ->
    iolist_to_binary([[L, $\n] || L <- lists:reverse(Lines)]).

%%====================================================================
%% Verification API
%%====================================================================

-spec find_binary() -> {ok, string()} | {error, {protocol_error, string()}}.
find_binary() ->
    spock_runner:find_binary(undefined).

-spec find_binary(string() | binary() | undefined) ->
    {ok, string()} | {error, {protocol_error, string()}}.
find_binary(Explicit) ->
    spock_runner:find_binary(Explicit).

-spec check(trace() | binary(), string() | binary()) ->
    {ok, report()} | {error, {protocol_error, term()}}.
check(Trace, Spec) ->
    check(Trace, Spec, #{}).

-spec check(trace() | binary(), string() | binary(), options()) ->
    {ok, report()} | {error, {protocol_error, term()}}.
check(Trace, Spec, Opts) when is_map(Opts) ->
    Ndjson =
        case Trace of
            {spock_trace, _} -> to_ndjson(Trace);
            Bin when is_binary(Bin) -> Bin
        end,
    spock_runner:check(Ndjson, Spec, Opts).

%% Assert conformance with strict coverage defaults
%% (`require_all_actions => true`, `require_all_fields => true`, `max_stutters => 0`).
%% Pass `#{partial => true}` or explicit overrides to relax them.
-spec assert_conforms(trace() | binary(), string() | binary()) -> report().
assert_conforms(Trace, Spec) ->
    assert_conforms(Trace, Spec, #{}).

-spec assert_conforms(trace() | binary(), string() | binary(), options()) -> report().
assert_conforms(Trace, Spec, Opts) when is_map(Opts) ->
    EffectiveOpts = spock_runner:apply_strict_defaults(Opts),
    case check(Trace, Spec, EffectiveOpts) of
        {ok, Report} ->
            case matches(Report) of
                true ->
                    Report;
                false ->
                    Msg = summary(Report),
                    case maps:get(print_error, Opts, true) of
                        true -> io:format("~n~ts~n", [Msg]);
                        false -> ok
                    end,
                    error({spock_conformance_error, Msg, Report})
            end;
        {error, Err} ->
            error(Err)
    end.

-spec matches(report()) -> boolean().
matches(Report) ->
    spock_runner:matches(Report).

-spec summary(report()) -> binary().
summary(Report) ->
    spock_runner:summary(Report).

%%====================================================================
%% Internal Helpers
%%====================================================================

to_bin(B) when is_binary(B) -> B;
to_bin(A) when is_atom(A) -> atom_to_binary(A, utf8);
to_bin(S) when is_list(S) -> unicode:characters_to_binary(S).
