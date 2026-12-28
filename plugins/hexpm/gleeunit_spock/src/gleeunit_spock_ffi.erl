-module(gleeunit_spock_ffi).
-export([
    start_collector/0,
    finish_collector/1,
    emit_init/1,
    emit_step/3,
    emit_observe/1,
    run/5,
    read_line/0,
    write_line/1,
    parse_drive_command/1,
    get_cli_args/0,
    halt_clean/0
]).

-define(COLLECTOR_KEY, '$gleeunit_spock_collector').

%% -------------------------------------------------------------------
%% Scoped collector & optional :telemetry forwarding (zero external deps)
%% -------------------------------------------------------------------

start_collector() ->
    Prev = get(?COLLECTOR_KEY),
    Ref = make_ref(),
    put(?COLLECTOR_KEY, {Ref, []}),
    {Ref, Prev}.

finish_collector({Ref, Prev}) ->
    Current = get(?COLLECTOR_KEY),
    case Prev of
        undefined -> erase(?COLLECTOR_KEY);
        _ -> put(?COLLECTOR_KEY, Prev)
    end,
    case Current of
        {Ref, []} ->
            <<>>;
        {Ref, RevLines} ->
            Lines = lists:reverse(RevLines),
            iolist_to_binary([lists:join(<<"\n">>, Lines), <<"\n">>]);
        _ ->
            <<>>
    end.

emit_init(StateJson) ->
    Line = iolist_to_binary([<<"{\"state\":">>, StateJson, <<"}">>]),
    push_line(Line),
    maybe_telemetry(init, #{state_json => StateJson}),
    nil.

emit_step(Action, ArgsJson, StateJson) ->
    ActionJson = iolist_to_binary(json:encode(Action)),
    Line = iolist_to_binary([
        <<"{\"action\":">>, ActionJson,
        <<",\"args\":">>, ArgsJson,
        <<",\"state\":">>, StateJson,
        <<"}">>
    ]),
    push_line(Line),
    maybe_telemetry(step, #{action => Action, args_json => ArgsJson, state_json => StateJson}),
    nil.

emit_observe(StateJson) ->
    Line = iolist_to_binary([<<"{\"state\":">>, StateJson, <<"}">>]),
    push_line(Line),
    maybe_telemetry(observe, #{state_json => StateJson}),
    nil.

push_line(Line) ->
    case get(?COLLECTOR_KEY) of
        {Ref, Acc} -> put(?COLLECTOR_KEY, {Ref, [Line | Acc]});
        _ -> ok
    end.

maybe_telemetry(Kind, Meta) ->
    case erlang:function_exported(telemetry, execute, 3) of
        true ->
            try telemetry:execute([spock, trace, Kind], #{count => 1}, Meta) of
                _ -> ok
            catch
                _:_ -> ok
            end;
        false ->
            ok
    end.

%% -------------------------------------------------------------------
%% `spock trace --json` execution & v1 JSON protocol validation
%% -------------------------------------------------------------------

run(SpockBin, Args, Ndjson, TimeoutMs, ExpectedModel) ->
    case find_binary(SpockBin) of
        {error, Msg} ->
            {error, {protocol_error, Msg}};
        {ok, BinPath} ->
            TmpPath = make_tmp_path(),
            case file:write_file(TmpPath, Ndjson) of
                {error, Reason} ->
                    {error, {protocol_error, iolist_to_binary(io_lib:format("failed to write temp trace file: ~p", [Reason]))}};
                ok ->
                    try
                        CliArgs = prepare_cli_args(Args, TmpPath),
                        exec_spock(BinPath, CliArgs, TimeoutMs, ExpectedModel)
                    after
                        _ = file:delete(TmpPath)
                    end
            end
    end.

find_binary(ExplicitBin) ->
    Candidate =
        case ExplicitBin of
            <<>> ->
                case os:getenv("SPOCK_BIN") of
                    false -> "";
                    "" -> "";
                    Env -> Env
                end;
            Bin ->
                unicode:characters_to_list(Bin)
        end,
    case Candidate of
        "" ->
            case os:find_executable("spock") of
                false ->
                    {error, <<"spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)">>};
                Found ->
                    {ok, Found}
            end;
        Path ->
            Abs = filename:absname(Path),
            case filelib:is_regular(Abs) of
                true ->
                    {ok, Abs};
                false ->
                    {error, iolist_to_binary([<<"spock binary not found: ">>, unicode:characters_to_binary(Abs)])}
            end
    end.

make_tmp_path() ->
    Dir =
        case os:getenv("TMPDIR") of
            false -> "/tmp";
            "" -> "/tmp";
            D -> D
        end,
    Unique = integer_to_list(erlang:unique_integer([positive, monotonic])),
    PidHash = integer_to_list(erlang:phash2(self())),
    filename:join(Dir, "gleeunit_spock_" ++ PidHash ++ "_" ++ Unique ++ ".jsonl").

prepare_cli_args([<<"trace">>, Spec, <<"-">> | Rest], TmpPath) ->
    AbsSpec = resolve_spec_path(Spec),
    [
        "trace",
        AbsSpec,
        TmpPath
        | [unicode:characters_to_list(A) || A <- Rest]
    ];
prepare_cli_args(Args, _TmpPath) ->
    [unicode:characters_to_list(A) || A <- Args].

resolve_spec_path(SpecBin) ->
    SpecStr = unicode:characters_to_list(SpecBin),
    case filename:pathtype(SpecStr) of
        relative -> filename:absname(SpecStr);
        _ -> SpecStr
    end.

exec_spock(BinPath, CliArgs, TimeoutMs, ExpectedModel) ->
    try
        Port = open_port(
            {spawn_executable, BinPath},
            [
                {args, CliArgs},
                binary,
                exit_status,
                hide,
                {env, [{"NO_COLOR", "1"}]}
            ]
        ),
        case collect_port(Port, TimeoutMs, []) of
            {timeout} ->
                {error, {protocol_error, iolist_to_binary(io_lib:format("spock trace timed out after ~pms", [TimeoutMs]))}};
            {ok, Status, Stdout} ->
                validate_report(Status, string:trim(Stdout), ExpectedModel)
        end
    catch
        error:Reason ->
            {error, {protocol_error, iolist_to_binary(io_lib:format("failed to spawn spock: ~p", [Reason]))}}
    end.

collect_port(Port, TimeoutMs, Acc) ->
    receive
        {Port, {data, Chunk}} ->
            collect_port(Port, TimeoutMs, [Chunk | Acc]);
        {Port, {exit_status, Status}} ->
            {ok, Status, iolist_to_binary(lists:reverse(Acc))}
    after TimeoutMs ->
        try port_close(Port) of
            _ -> ok
        catch
            _:_ -> ok
        end,
        drain_port(Port),
        {timeout}
    end.

drain_port(Port) ->
    receive
        {Port, _} -> drain_port(Port)
    after 0 ->
        ok
    end.

validate_report(Status, <<>>, _ExpectedModel) ->
    {error, {protocol_error, iolist_to_binary(io_lib:format("spock trace exited with status ~p and wrote no JSON report", [Status]))}};
validate_report(Status, Stdout, ExpectedModel) ->
    try json:decode(Stdout) of
        Doc when is_map(Doc) ->
            validate_doc(Status, Doc, ExpectedModel);
        _ ->
            {error, {protocol_error, <<"spock trace report is not a JSON object">>}}
    catch
        _:Reason ->
            {error, {protocol_error, iolist_to_binary(io_lib:format("spock trace stdout is not valid JSON: ~p", [Reason]))}}
    end.

validate_doc(Status, #{<<"version">> := Version, <<"outcome">> := RawOutcome} = RawDoc, ExpectedModel)
  when is_integer(Version), Version >= 1, Version =< 3, is_map(RawOutcome) ->
    RawKind = maps:get(<<"kind">>, RawOutcome, <<>>),
    Kind =
        case RawKind of
            <<"gate_failed">> -> <<"coverage">>;
            _ -> RawKind
        end,
    Outcome = RawOutcome#{<<"kind">> => Kind},
    Doc = RawDoc#{<<"outcome">> => Outcome},
    case exit_for_outcome(Kind, Outcome) of
        unknown ->
            {error, {protocol_error, iolist_to_binary([<<"unknown outcome kind: ">>, to_bin(Kind)])}};
        ExpectedExit when Status =/= ExpectedExit ->
            {error, {protocol_error, iolist_to_binary(io_lib:format("exit ~p disagrees with outcome ~s (expected ~p)", [Status, Kind, ExpectedExit]))}};
        _ExpectedExit ->
            DocModel = maps:get(<<"model">>, Doc, null),
            case ExpectedModel =/= <<>> andalso Kind =/= <<"error">> andalso DocModel =/= ExpectedModel of
                true ->
                    {error, {protocol_error, iolist_to_binary(io_lib:format("report model ~p disagrees with requested ~s", [DocModel, ExpectedModel]))}};
                false ->
                    ModelOpt =
                        case DocModel of
                            M when is_binary(M) -> {some, M};
                            _ -> none
                        end,
                    Spec = to_bin(maps:get(<<"spec">>, Doc, <<>>)),
                    States = maps:get(<<"states">>, Doc, 0),
                    Matched = maps:get(<<"matched">>, Doc, 0),
                    SummaryText = format_summary(Doc),
                    {ok, {report, Spec, ModelOpt, map_outcome(Kind, Outcome), States, Matched, Status, SummaryText}}
            end
    end;
validate_doc(_Status, _Doc, _ExpectedModel) ->
    {error, {protocol_error, <<"spock trace report missing version 1..3 or outcome">>}}.

%% A run past --max-states is an error with cause "budget", exit 20.
exit_for_outcome(<<"error">>, #{<<"cause">> := <<"budget">>}) -> 20;
exit_for_outcome(Kind, _) -> exit_for_kind(Kind).

exit_for_kind(<<"matches">>) -> 0;
exit_for_kind(<<"invariant">>) -> 12;
exit_for_kind(<<"step_property">>) -> 13;
exit_for_kind(<<"diverges">>) -> 14;
exit_for_kind(<<"coverage">>) -> 16;
exit_for_kind(<<"error">>) -> 150;
exit_for_kind(_) -> unknown.

map_outcome(<<"matches">>, _) -> matches;
map_outcome(<<"diverges">>, O) -> {diverges, maps:get(<<"line">>, O, 0)};
map_outcome(<<"invariant">>, O) -> {invariant, to_bin(maps:get(<<"name">>, O, <<>>)), maps:get(<<"line">>, O, 0)};
map_outcome(<<"step_property">>, O) -> {step_property, to_bin(maps:get(<<"name">>, O, <<>>)), maps:get(<<"line">>, O, 0)};
map_outcome(<<"coverage">>, O) -> {coverage, [to_bin(E) || E <- maps:get(<<"errors">>, O, [])]};
map_outcome(<<"error">>, O) -> {checker_error, to_bin(maps:get(<<"message">>, O, <<>>))}.

format_summary(Doc) ->
    Spec = to_bin(maps:get(<<"spec">>, Doc, <<>>)),
    Label =
        case maps:get(<<"model">>, Doc, null) of
            M when is_binary(M), byte_size(M) > 0 ->
                iolist_to_binary([Spec, <<" (model ">>, M, <<")">>]);
            _ ->
                Spec
        end,
    Matched = maps:get(<<"matched">>, Doc, 0),
    States = maps:get(<<"states">>, Doc, 0),
    O = maps:get(<<"outcome">>, Doc, #{}),
    Kind = maps:get(<<"kind">>, O, <<>>),
    Line = maps:get(<<"line">>, O, 0),
    case Kind of
        <<"matches">> ->
            iolist_to_binary(io_lib:format("trace conforms to ~s (~p/~p states)", [Label, Matched, States]));
        <<"diverges">> ->
            Misses = maps:get(<<"misses">>, O, []),
            WhyBlock = format_misses(Misses),
            Beh = format_behavior(Doc, Line, <<"diverges here">>),
            iolist_to_binary([
                io_lib:format("trace diverges from ~s at line ~p (~p/~p states matched)", [Label, Line, Matched, States]),
                WhyBlock,
                Beh
            ]);
        <<"invariant">> ->
            Name = to_bin(maps:get(<<"name">>, O, <<>>)),
            Beh = format_behavior(Doc, Line, <<"invariant violated">>),
            iolist_to_binary([
                io_lib:format("trace violates invariant ~s in ~s at line ~p (~p/~p states)", [Name, Label, Line, Matched, States]),
                Beh
            ]);
        <<"step_property">> ->
            Name = to_bin(maps:get(<<"name">>, O, <<>>)),
            Beh = format_behavior(Doc, Line, <<"step property violated">>),
            iolist_to_binary([
                io_lib:format("trace violates step property ~s in ~s at line ~p (~p/~p states)", [Name, Label, Line, Matched, States]),
                Beh
            ]);
        <<"coverage">> ->
            Errs = [iolist_to_binary([<<"\n    - ">>, to_bin(E)]) || E <- maps:get(<<"errors">>, O, [])],
            iolist_to_binary([
                io_lib:format("trace failed coverage gates for ~s (~p/~p states matched)\n\n  coverage errors:", [Label, Matched, States]),
                Errs,
                <<"\n\n  hint: pass `spock.partial()` if a partial scenario is intentional">>
            ]);
        <<"error">> ->
            Msg = to_bin(maps:get(<<"message">>, O, <<>>)),
            iolist_to_binary([<<"spock trace error for ">>, Label, <<": ">>, Msg]);
        _ ->
            iolist_to_binary([<<"spock trace outcome ">>, to_bin(Kind)])
    end.

format_misses([]) -> <<>>;
format_misses(Misses) when is_list(Misses) ->
    Lines = [format_miss(M) || M <- Misses],
    iolist_to_binary([<<"\n\n  why:">>, Lines]);
format_misses(_) -> <<>>.

format_miss(#{<<"why">> := #{<<"kind">> := <<"differs">>} = W}) ->
    Step = maps:get(<<"step">>, W, #{}),
    Act =
        case maps:get(<<"action">>, Step, null) of
            A when is_binary(A) -> A;
            _ -> <<"init">>
        end,
    Diffs = maps:get(<<"differences">>, W, []),
    DiffStrs = [
        iolist_to_binary([
            to_bin(maps:get(<<"path">>, D, <<>>)),
            <<": spec expects ">>,
            json:encode(maps:get(<<"spec">>, D, null)),
            <<", observed ">>,
            json:encode(maps:get(<<"seen">>, D, null))
        ])
        || D <- Diffs
    ],
    iolist_to_binary([<<"\n    ">>, Act, <<" -> ">>, lists:join(<<", ">>, DiffStrs)]);
format_miss(#{<<"why">> := #{<<"kind">> := <<"not_enabled">>}} = M) ->
    From = maps:get(<<"from">>, M, #{}),
    Act =
        case maps:get(<<"action">>, From, null) of
            A when is_binary(A) -> A;
            _ -> <<"init">>
        end,
    iolist_to_binary([<<"\n    action is not enabled after ">>, Act]);
format_miss(#{<<"why">> := #{<<"kind">> := <<"arguments">>} = W}) ->
    Args = maps:get(<<"arguments">>, W, []),
    iolist_to_binary([<<"\n    action enabled only with arguments: ">>, json:encode(Args)]);
format_miss(M) ->
    iolist_to_binary([<<"\n    ">>, json:encode(M)]).

format_behavior(Doc, FailLine, Tag) ->
    Steps = maps:get(<<"behavior">>, Doc, []),
    case Steps of
        [] ->
            <<>>;
        _ when is_list(Steps) ->
            Rows = [format_step_row(S, FailLine, Tag) || S <- Steps],
            HasFail = lists:any(fun(S) -> maps:get(<<"line">>, S, -1) =:= FailLine end, Steps),
            Extra =
                case FailLine > 0 andalso not HasFail of
                    true ->
                        [io_lib:format("\n    ~2B  x ~s", [FailLine, Tag])];
                    false ->
                        []
                end,
            iolist_to_binary([<<"\n\n  trace:">>, Rows, Extra]);
        _ ->
            <<>>
    end.

format_step_row(S, FailLine, Tag) ->
    Line = maps:get(<<"line">>, S, 0),
    Act =
        case maps:get(<<"action">>, S, null) of
            A when is_binary(A) -> A;
            _ -> <<"init">>
        end,
    StateJson = iolist_to_binary(json:encode(maps:get(<<"state">>, S, #{}))),
    Marker =
        case Line =:= FailLine of
            true -> iolist_to_binary([<<"  <-- ">>, Tag]);
            false -> <<>>
        end,
    io_lib:format("\n    ~2B  ~-18s ~s~s", [Line, Act, StateJson, Marker]).

to_bin(B) when is_binary(B) -> B;
to_bin(L) when is_list(L) -> unicode:characters_to_binary(L);
to_bin(Other) -> iolist_to_binary(io_lib:format("~p", [Other])).

%% -------------------------------------------------------------------
%% `mode = drive` stdio & JSON command FFI
%% -------------------------------------------------------------------

read_line() ->
    case io:get_line(standard_io, "") of
        eof -> none;
        {error, _Reason} -> none;
        Data when is_list(Data) -> {some, unicode:characters_to_binary(Data)};
        Data when is_binary(Data) -> {some, Data}
    end.

write_line(Bin) ->
    ok = file:write(standard_io, [Bin, <<"\n">>]),
    nil.

get_cli_args() ->
    [unicode:characters_to_binary(A) || A <- init:get_plain_arguments()].

halt_clean() ->
    halt(0).

parse_drive_command(LineBin) ->
    try json:decode(LineBin) of
        #{<<"op">> := <<"reset">>} = Map ->
            Run =
                case maps:get(<<"run">>, Map, 0) of
                    R when is_integer(R) -> R;
                    _ -> 0
                end,
            Seed =
                case maps:get(<<"seed">>, Map, 0) of
                    S when is_integer(S) -> S;
                    _ -> 0
                end,
            Faults =
                case maps:get(<<"faults">>, Map, #{}) of
                    FMap when is_map(FMap) ->
                        lists:sort([
                            {to_bin(K), V}
                            || {K, V} <- maps:to_list(FMap), is_integer(V)
                        ]);
                    _ ->
                        []
                end,
            {drive_reset, {reset_context, Run, Seed, Faults}};
        #{<<"op">> := <<"step">>, <<"action">> := Action} = Map when is_binary(Action) ->
            ArgsRaw = maps:get(<<"args">>, Map, []),
            Args =
                case is_list(ArgsRaw) of
                    true -> [to_json_value(A) || A <- ArgsRaw];
                    false -> []
                end,
            {drive_step, Action, Action, Args};
        #{<<"op">> := <<"quit">>} ->
            drive_quit;
        Other ->
            {drive_invalid, iolist_to_binary(io_lib:format("unexpected drive command: ~p", [Other]))}
    catch
        Class:Reason ->
            {drive_invalid, iolist_to_binary(io_lib:format("invalid drive JSON (~p:~p)", [Class, Reason]))}
    end.

to_json_value(null) -> json_null;
to_json_value(true) -> {json_bool, true};
to_json_value(false) -> {json_bool, false};
to_json_value(N) when is_integer(N) -> {json_int, N};
to_json_value(F) when is_float(F) -> {json_float, F};
to_json_value(S) when is_binary(S) -> {json_string, S};
to_json_value(L) when is_list(L) -> {json_array, [to_json_value(I) || I <- L]};
to_json_value(M) when is_map(M) ->
    {json_object, [{to_bin(K), to_json_value(V)} || {K, V} <- maps:to_list(M)]};
to_json_value(Other) ->
    {json_string, to_bin(Other)}.
