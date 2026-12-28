-module(gleeunit_spock_dst_ffi).
-export([
    get_env/1,
    file_exists/1,
    splitmix_init/1,
    splitmix_next_u32/1,
    write_stdout_line/1,
    ctl_file_exchange/2,
    float_to_json/1
]).

-define(MASK64, 16#FFFFFFFFFFFFFFFF).
-define(GAMMA, 16#9E3779B97F4A7C15).
-define(MUL1, 16#BF58476D1CE4E5B9).
-define(MUL2, 16#94D049BB133111EB).

get_env(Name) ->
    case os:getenv(binary_to_list(Name)) of
        false -> {error, nil};
        Val -> {ok, list_to_binary(Val)}
    end.

file_exists(Path) ->
    filelib:is_file(binary_to_list(Path)).

splitmix_init(Seed) ->
    (Seed bxor ?GAMMA) band ?MASK64.

splitmix_next_u32(State) ->
    Next = (State + ?GAMMA) band ?MASK64,
    Z1 = ((Next bxor (Next bsr 30)) * ?MUL1) band ?MASK64,
    Z2 = ((Z1 bxor (Z1 bsr 27)) * ?MUL2) band ?MASK64,
    Out = (Z2 bxor (Z2 bsr 31)) band ?MASK64,
    {Out bsr 32, Next}.

write_stdout_line(Line) ->
    io:put_chars(standard_io, [Line, $\n]),
    nil.

ctl_file_exchange(Path, Line) ->
    case file:open(binary_to_list(Path), [read, write, raw, binary]) of
        {ok, Fd} ->
            Res =
                case file:write(Fd, [Line, $\n]) of
                    ok -> read_ctl_line(Fd, <<>>);
                    {error, Reason} -> {error, list_to_binary(io_lib:format("write failed: ~p", [Reason]))}
                end,
            _ = file:close(Fd),
            Res;
        {error, Reason} ->
            {error, list_to_binary(io_lib:format("open failed: ~p", [Reason]))}
    end.

read_ctl_line(Fd, Acc) ->
    case file:read(Fd, 1) of
        {ok, <<$\n>>} -> {ok, Acc};
        {ok, Byte} -> read_ctl_line(Fd, <<Acc/binary, Byte/binary>>);
        eof ->
            case Acc of
                <<>> -> {error, <<"empty response">>};
                _ -> {ok, Acc}
            end;
        {error, Reason} ->
            {error, list_to_binary(io_lib:format("read failed: ~p", [Reason]))}
    end.

float_to_json(F) ->
    float_to_binary(F, [short]).
