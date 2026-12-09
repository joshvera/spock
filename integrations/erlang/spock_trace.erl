%% Local CLI recipe, not an implementation of the proposed runner-neutral core.
-module(spock_trace).
-export([check/4]).

%% Erlang ports cannot half-close stdin while retaining stdout/exit status.
%% A private file supplies stdin through a fixed shell redirection. No dynamic
%% value is interpolated into shell code; all paths/model names are argv entries.
check(Binary, Spec, Model, Records) ->
    true = filelib:is_regular(Binary),
    Dir = filename:join(os:getenv("TMPDIR", "/tmp"),
        "spock-erlang-" ++ os:getpid() ++ "-" ++
        integer_to_list(erlang:unique_integer([positive, monotonic]))),
    ok = file:make_dir(Dir),
    Input = filename:join(Dir, "observed.ndjson"),
    Stderr = filename:join(Dir, "stderr"),
    try
        ok = file:write_file(Input, [[json:encode(R), $\n] || R <- Records]),
        Script = "exec \"$1\" trace \"$2\" - --model \"$3\" --json < \"$4\" 2> \"$5\"",
        Port = open_port({spawn_executable, "/bin/sh"}, [
            {args, ["-c", Script, "spock-trace", Binary, filename:absname(Spec),
                    Model, Input, Stderr]},
            binary, use_stdio, exit_status, eof
        ]),
        try
            Deadline = erlang:monotonic_time(millisecond) + 3000,
            {Status, Output} = collect(Port, Deadline, [], 0, false, undefined),
            Report = json:decode(Output),
            #{<<"version">> := 1, <<"model">> := ReportModel,
              <<"states">> := States, <<"matched">> := Matched,
              <<"outcome">> := #{<<"kind">> := Kind}} = Report,
            true = ReportModel =:= list_to_binary(Model),
            true = is_integer(States) andalso States >= 0,
            true = is_integer(Matched) andalso Matched >= 0 andalso Matched =< States,
            %% Infrastructure failures and exit/report disagreement are never
            %% accepted as evidence of a known bad implementation.
            Kind = kind_for_exit(Status),
            #{status => Status, report => Report}
        after
            try port_close(Port) catch error:badarg -> ok end
        end
    after
        file:delete(Input),
        file:delete(Stderr),
        file:del_dir(Dir)
    end.

collect(_Port, _Deadline, Chunks, _Bytes, true, Status) when is_integer(Status) ->
    {Status, iolist_to_binary(lists:reverse(Chunks))};
collect(Port, Deadline, Chunks, Bytes, Eof, Status) ->
    Remaining = max(0, Deadline - erlang:monotonic_time(millisecond)),
    receive
        {Port, {data, Data}} when Bytes + byte_size(Data) =< 262144 ->
            collect(Port, Deadline, [Data | Chunks], Bytes + byte_size(Data), Eof, Status);
        {Port, {data, _}} ->
            error(spock_output_limit);
        {Port, eof} ->
            collect(Port, Deadline, Chunks, Bytes, true, Status);
        {Port, {exit_status, Exit}} ->
            collect(Port, Deadline, Chunks, Bytes, Eof, Exit)
    after Remaining ->
        error(spock_timeout)
    end.

kind_for_exit(0) -> <<"matches">>;
kind_for_exit(12) -> <<"invariant">>;
kind_for_exit(13) -> <<"step_property">>;
kind_for_exit(14) -> <<"diverges">>;
kind_for_exit(16) -> <<"coverage">>;
kind_for_exit(150) -> <<"error">>;
kind_for_exit(Other) -> error({unexpected_spock_exit, Other}).
