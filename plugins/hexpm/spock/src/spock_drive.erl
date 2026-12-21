%%%-------------------------------------------------------------------
%%% @doc Reusable stdio JSON driver loop for `spock test` (`mode = drive`)
%%% and `spock trace drive`.
%%%
%%% Implements Spock's line-delimited JSON stdio wire protocol:
%%% <ul>
%%%   <li><code>{"op":"reset","run":N,"seed":S,"faults":{...}}</code> -&gt; <code>{"state":{...}}</code></li>
%%%   <li><code>{"op":"step","action":"State::foo","args":[...]}</code> -&gt; <code>{"state":{...}}</code> or <code>{"error":"..."}</code></li>
%%%   <li><code>{"op":"quit"}</code> -&gt; clean exit</li>
%%% </ul>
%%%
%%% Supports both pure functional state machines (threading `Ctx`) and
%%% process-backed (`gen_server`) implementations.
%%% @end
%%%-------------------------------------------------------------------
-module(spock_drive).

-export([
    run/1,
    run/2,
    handle_line/3,
    handle_line/4,
    strip_action_prefix/1
]).

-export_type([callbacks/0, options/0, reset_meta/0]).

-type reset_meta() :: #{
    run := integer(),
    seed := integer(),
    faults := map()
}.

-type reset_result() ::
    map()
    | {ok, map()}
    | {ok, map(), term()}
    | {map(), term()}
    | {error, term()}
    | {error, term(), term()}.

-type step_result() ::
    map()
    | {ok, map()}
    | {ok, map(), term()}
    | {map(), term()}
    | {error, term()}
    | {error, term(), term()}.

-type callbacks() :: #{
    reset := fun((reset_meta()) -> reset_result()) | fun(() -> reset_result()),
    step :=
        fun((binary(), [term()], term()) -> step_result())
        | fun((binary(), [term()]) -> step_result()),
    quit => fun((term()) -> term()) | fun(() -> term())
}.

-type options() :: #{
    strip_prefix => boolean(),
    init_ctx => term(),
    read_line => fun(() -> binary() | eof | {error, term()}),
    write_line => fun((binary()) -> ok)
}.

%%====================================================================
%% Public API
%%====================================================================

-spec run(callbacks()) -> ok.
run(Callbacks) when is_map(Callbacks) ->
    run(Callbacks, #{}).

-spec run(callbacks(), options()) -> ok.
run(Callbacks, Opts) when is_map(Callbacks), is_map(Opts) ->
    validate_callbacks(Callbacks),
    UseStdio = not maps:is_key(read_line, Opts) andalso not maps:is_key(write_line, Opts),
    case UseStdio of
        true -> ok = io:setopts(standard_io, [binary, {encoding, utf8}]);
        false -> ok
    end,
    ReadLine = maps:get(read_line, Opts, fun() -> io:get_line(standard_io, "") end),
    WriteLine = maps:get(write_line, Opts, fun(Bin) -> ok = file:write(standard_io, Bin) end),
    InitCtx = maps:get(init_ctx, Opts, undefined),
    FinalCtx = loop(ReadLine, WriteLine, InitCtx, Callbacks, Opts),
    maybe_quit(Callbacks, FinalCtx),
    ok.

%% Handle a single JSON protocol line. Useful for unit testing drivers directly.
-spec handle_line(binary(), term(), callbacks()) ->
    {reply, map(), term()} | {quit, term()}.
handle_line(LineBin, Ctx, Callbacks) ->
    handle_line(LineBin, Ctx, Callbacks, #{}).

-spec handle_line(binary(), term(), callbacks(), options()) ->
    {reply, map(), term()} | {quit, term()}.
handle_line(LineBin, Ctx, Callbacks, Opts) when is_binary(LineBin), is_map(Callbacks), is_map(Opts) ->
    try json:decode(LineBin) of
        #{<<"op">> := <<"quit">>} ->
            {quit, Ctx};
        #{<<"op">> := <<"reset">>} = Req ->
            Meta = #{
                run => maps:get(<<"run">>, Req, 0),
                seed => maps:get(<<"seed">>, Req, 0),
                faults => maps:get(<<"faults">>, Req, #{})
            },
            invoke_reset(maps:get(reset, Callbacks), Meta, Ctx);
        #{<<"op">> := <<"step">>, <<"action">> := RawAction} = Req when is_binary(RawAction) ->
            Action =
                case maps:get(strip_prefix, Opts, true) of
                    true -> strip_action_prefix(RawAction);
                    false -> RawAction
                end,
            Args =
                case maps:get(<<"args">>, Req, []) of
                    List when is_list(List) -> List;
                    _ -> []
                end,
            invoke_step(maps:get(step, Callbacks), Action, Args, Ctx);
        Other ->
            {reply, #{<<"error">> => format_error({unexpected_request, Other})}, Ctx}
    catch
        Class:Reason ->
            {reply, #{<<"error">> => format_error({invalid_json, Class, Reason})}, Ctx}
    end.

%% Strip struct/module qualification from Spock action names
%% (e.g. `<<"State::reserve">>` -> `<<"reserve">>`).
-spec strip_action_prefix(binary()) -> binary().
strip_action_prefix(Action) when is_binary(Action) ->
    case binary:split(Action, <<"::">>, [global]) of
        [] -> Action;
        Parts -> lists:last(Parts)
    end.

%%====================================================================
%% Internal Helpers
%%====================================================================

validate_callbacks(#{reset := Reset, step := Step})
  when (is_function(Reset, 1) orelse is_function(Reset, 0)) andalso
       (is_function(Step, 3) orelse is_function(Step, 2)) ->
    ok;
validate_callbacks(_) ->
    error({badarg, "spock_drive requires callbacks #{reset := fun/0|1, step := fun/2|3}"}).

loop(ReadLine, WriteLine, Ctx, Callbacks, Opts) ->
    case ReadLine() of
        eof ->
            Ctx;
        {error, _Reason} ->
            Ctx;
        Line ->
            Trimmed = string:trim(to_bin(Line)),
            case Trimmed of
                <<>> ->
                    loop(ReadLine, WriteLine, Ctx, Callbacks, Opts);
                _ ->
                    case handle_line(Trimmed, Ctx, Callbacks, Opts) of
                        {quit, NextCtx} ->
                            NextCtx;
                        {reply, ResponseMap, NextCtx} ->
                            Encoded = iolist_to_binary([json:encode(ResponseMap), $\n]),
                            ok = WriteLine(Encoded),
                            loop(ReadLine, WriteLine, NextCtx, Callbacks, Opts)
                    end
            end
    end.

invoke_reset(ResetFun, Meta, Ctx) ->
    try
        Result =
            case erlang:fun_info(ResetFun, arity) of
                {arity, 1} -> ResetFun(Meta);
                {arity, 0} -> ResetFun()
            end,
        normalize_result(Result, Ctx)
    catch
        Class:Reason ->
            {reply, #{<<"error">> => format_error({Class, Reason})}, Ctx}
    end.

invoke_step(StepFun, Action, Args, Ctx) ->
    try
        Result =
            case erlang:fun_info(StepFun, arity) of
                {arity, 3} -> StepFun(Action, Args, Ctx);
                {arity, 2} -> StepFun(Action, Args)
            end,
        normalize_result(Result, Ctx)
    catch
        Class:Reason ->
            {reply, #{<<"error">> => format_error({Class, Reason})}, Ctx}
    end.

normalize_result({ok, State, NewCtx}, _Ctx) when is_map(State) ->
    {reply, #{<<"state">> => spock_collector:sanitize_state(State)}, NewCtx};
normalize_result({ok, State}, Ctx) when is_map(State) ->
    {reply, #{<<"state">> => spock_collector:sanitize_state(State)}, Ctx};
normalize_result({State, NewCtx}, _Ctx) when is_map(State) ->
    {reply, #{<<"state">> => spock_collector:sanitize_state(State)}, NewCtx};
normalize_result(State, Ctx) when is_map(State) ->
    {reply, #{<<"state">> => spock_collector:sanitize_state(State)}, Ctx};
normalize_result({error, Reason, NewCtx}, _Ctx) ->
    {reply, #{<<"error">> => format_error(Reason)}, NewCtx};
normalize_result({error, Reason}, Ctx) ->
    {reply, #{<<"error">> => format_error(Reason)}, Ctx};
normalize_result(Other, Ctx) ->
    {reply, #{<<"error">> => format_error({invalid_callback_return, Other})}, Ctx}.

maybe_quit(#{quit := QuitFun}, Ctx) when is_function(QuitFun, 1) ->
    try QuitFun(Ctx) catch _:_ -> ok end;
maybe_quit(#{quit := QuitFun}, _Ctx) when is_function(QuitFun, 0) ->
    try QuitFun() catch _:_ -> ok end;
maybe_quit(_, _) ->
    ok.

format_error(Bin) when is_binary(Bin) ->
    Bin;
format_error(Atom) when is_atom(Atom) ->
    atom_to_binary(Atom, utf8);
format_error(Str) when is_list(Str) ->
    case io_lib:printable_unicode_list(Str) of
        true -> unicode:characters_to_binary(Str);
        false -> unicode:characters_to_binary(io_lib:format("~tp", [Str]))
    end;
format_error(Term) ->
    unicode:characters_to_binary(io_lib:format("~tp", [Term])).

to_bin(B) when is_binary(B) -> B;
to_bin(S) when is_list(S) -> unicode:characters_to_binary(S).
