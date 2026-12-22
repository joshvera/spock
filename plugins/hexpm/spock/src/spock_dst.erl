%%%-------------------------------------------------------------------
%%% @doc Deterministic Simulation Testing (DST) guest SDK for BEAM targets
%%% running inside `spock-dst-wasm` (AtomVM WASI) or standard Erlang/OTP.
%%%
%%% Zero external dependencies (no OTP 27 `json`, `file`, or third-party
%%% crates required on AtomVM). Provides:
%%% <ul>
%%%   <li>Environment helpers (`env_seed/0,1`, `env_steps/1`, `env_faults/0`,
%%%       `is_atomvm/0`).</li>
%%%   <li>Deterministic PRNG (`rng_from_env/0`, `rng_from_seed/1`,
%%%       `rng_from_atomvm/0`, `rng_next_u64/1`, `rng_int/2`, `rng_range/3`,
%%%       `rng_chance_pct/2`, `rng_choose/2`, `rng_shuffle/2`).</li>
%%%   <li>Zero-dependency JSONL trace emitter (`emit_init/1,2`,
%%%       `emit_step/2,3,4`, `emitter_stdout/0`, `emitter_new/1`).</li>
%%%   <li>Host control-plane client for `/dev/spock_ctl` (`ctl_connect/0,1`,
%%%       `ctl_vfs_*`, `ctl_time_*`, `ctl_net_*`, `ctl_faults_*`,
%%%       `ctl_trace_*`, `ctl_snapshot_*`).</li>
%%%   <li>Process-based programmable spy (`spy_*`) and deterministic race
%%%       barrier (`barrier_*`) compatible with both AtomVM and OTP.</li>
%%% </ul>
%%% @end
%%%-------------------------------------------------------------------
-module(spock_dst).

-export([
    %% Environment & runtime
    ctl_path/0,
    is_atomvm/0,
    env_seed/0,
    env_seed/1,
    env_steps/1,
    env_faults/0,
    %% Zero-dependency JSON
    json_encode/1,
    json_decode/1,
    %% Deterministic PRNG
    rng_from_env/0,
    rng_from_seed/1,
    rng_from_atomvm/0,
    rng_next_u64/1,
    rng_next_u32/1,
    rng_int/2,
    rng_range/3,
    rng_chance_pct/2,
    rng_choose/2,
    rng_shuffle/2,
    %% JSONL trace emitter
    emitter_stdout/0,
    emitter_new/1,
    encode_init/1,
    encode_step/2,
    encode_step/3,
    emit_init/1,
    emit_init/2,
    emit_step/2,
    emit_step/3,
    emit_step/4,
    %% /dev/spock_ctl control plane client
    ctl_connect/0,
    ctl_connect/1,
    ctl_try_connect/0,
    ctl_try_connect/1,
    ctl_from_transport/2,
    ctl_from_transport/3,
    ctl_close/1,
    ctl_call/2,
    ctl_ping/1,
    ctl_vfs_power_loss/1,
    ctl_vfs_inject_write_err/2,
    ctl_vfs_inject_torn_write/2,
    ctl_vfs_set_max_bytes/2,
    ctl_vfs_corrupt_file/4,
    ctl_vfs_stats/1,
    ctl_time_now/1,
    ctl_time_advance_ms/2,
    ctl_time_jump_wall_ms/2,
    ctl_net_partition_node/3,
    ctl_net_partition_link/5,
    ctl_net_heal/1,
    ctl_net_set_faults/4,
    ctl_net_stats/1,
    ctl_faults_chaos/3,
    ctl_faults_clear/1,
    ctl_trace_enable/2,
    ctl_trace_disable/1,
    ctl_trace_read/2,
    ctl_snapshot_save/2,
    ctl_snapshot_restore/2,
    %% Programmable spy
    spy_start/0,
    spy_start_link/0,
    spy_stop/1,
    spy_push/2,
    spy_clear_behaviors/1,
    spy_invoke/3,
    spy_calls/1,
    spy_call_count/1,
    spy_reset/1,
    %% Deterministic race barrier
    barrier_start/1,
    barrier_start/2,
    barrier_start_link/1,
    barrier_start_link/2,
    barrier_arrive/1,
    barrier_arrive/2,
    barrier_arrive/3,
    barrier_stats/1,
    barrier_stop/1
]).

-export_type([rng/0, emitter/0, ctl/0, spy_action/0]).

-define(CTL_PATH, <<"/dev/spock_ctl">>).
-define(MASK64, 16#FFFFFFFFFFFFFFFF).
-define(GOLDEN64, 16#9E3779B97F4A7C15).
-define(MIX1, 16#BF58476D1CE4E5B9).
-define(MIX2, 16#94D049BB133111EB).

-type rng() :: {spock_dst_rng, splitmix64, non_neg_integer()} | {spock_dst_rng, atomvm, undefined}.
-type emitter() :: {spock_dst_emitter, stdout | pid() | fun((binary()) -> term())}.
-type ctl() :: {spock_dst_ctl, atomvm | otp | custom, term()}.
-type spy_action() :: call_through | {return, term()} | {apply, fun((term()) -> term())}.

%%====================================================================
%% Environment & Runtime Detection
%%====================================================================

-spec ctl_path() -> binary().
ctl_path() ->
    ?CTL_PATH.

-spec is_atomvm() -> boolean().
is_atomvm() ->
    try
        _ = atomvm:platform(),
        true
    catch
        error:undef -> false;
        _:_ -> false
    end.

-spec env_seed() -> non_neg_integer().
env_seed() ->
    env_seed(0).

-spec env_seed(non_neg_integer()) -> non_neg_integer().
env_seed(Default) ->
    parse_env_int("SPOCK_SEED", Default).

-spec env_steps(non_neg_integer()) -> non_neg_integer().
env_steps(Default) ->
    parse_env_int("SPOCK_STEPS", Default).

-spec env_faults() -> map().
env_faults() ->
    case os:getenv("SPOCK_FAULTS") of
        false ->
            #{};
        "" ->
            #{};
        Str ->
            case json_decode(list_to_binary(Str)) of
                {ok, Map} when is_map(Map) -> Map;
                _ -> #{}
            end
    end.

parse_env_int(Name, Default) ->
    case os:getenv(Name) of
        false ->
            Default;
        "" ->
            Default;
        Str ->
            try
                list_to_integer(trim_ascii(Str))
            catch
                _:_ -> Default
            end
    end.

trim_ascii([C | Rest]) when C =:= $\s; C =:= $\t; C =:= $\n; C =:= $\r ->
    trim_ascii(Rest);
trim_ascii(List) ->
    lists:reverse(trim_ascii_lead(lists:reverse(List))).

trim_ascii_lead([C | Rest]) when C =:= $\s; C =:= $\t; C =:= $\n; C =:= $\r ->
    trim_ascii_lead(Rest);
trim_ascii_lead(List) ->
    List.

%%====================================================================
%% Deterministic PRNG (SplitMix64 + AtomVM WASI backend)
%%====================================================================

-spec rng_from_env() -> rng().
rng_from_env() ->
    case is_atomvm() of
        true -> rng_from_atomvm();
        false -> rng_from_seed(env_seed())
    end.

-spec rng_from_seed(integer()) -> rng().
rng_from_seed(Seed) when is_integer(Seed) ->
    State = (Seed bxor ?GOLDEN64) band ?MASK64,
    {spock_dst_rng, splitmix64, State}.

-spec rng_from_atomvm() -> rng().
rng_from_atomvm() ->
    {spock_dst_rng, atomvm, undefined}.

-spec rng_next_u64(rng()) -> {non_neg_integer(), rng()}.
rng_next_u64({spock_dst_rng, splitmix64, State}) ->
    NextState = (State + ?GOLDEN64) band ?MASK64,
    Z1 = ((NextState bxor (NextState bsr 30)) * ?MIX1) band ?MASK64,
    Z2 = ((Z1 bxor (Z1 bsr 27)) * ?MIX2) band ?MASK64,
    Out = (Z2 bxor (Z2 bsr 31)) band ?MASK64,
    {Out, {spock_dst_rng, splitmix64, NextState}};
rng_next_u64({spock_dst_rng, atomvm, undefined} = Rng) ->
    Val =
        try
            <<N:64/unsigned-little-integer>> = atomvm:rand_bytes(8),
            N
        catch
            _:_ ->
                A = atomvm:random() band 16#7FFFFFFF,
                B = atomvm:random() band 16#7FFFFFFF,
                C = atomvm:random() band 16#3,
                ((A bsl 33) bor (B bsl 2) bor C) band ?MASK64
        end,
    {Val, Rng}.

-spec rng_next_u32(rng()) -> {non_neg_integer(), rng()}.
rng_next_u32({spock_dst_rng, atomvm, undefined} = Rng) ->
    Val =
        try
            <<N:32/unsigned-little-integer>> = atomvm:rand_bytes(4),
            N
        catch
            _:_ -> atomvm:random() band 16#7FFFFFFF
        end,
    {Val, Rng};
rng_next_u32(Rng) ->
    {U64, Rng1} = rng_next_u64(Rng),
    {U64 bsr 32, Rng1}.

-spec rng_int(rng(), integer()) -> {non_neg_integer(), rng()}.
rng_int(Rng, Bound) when Bound =< 0 ->
    {0, Rng};
rng_int({spock_dst_rng, atomvm, undefined} = Rng, Bound) when Bound =< 16#7FFFFFFF ->
    {atomvm:random() rem Bound, Rng};
rng_int(Rng, Bound) ->
    {Val, Rng1} = rng_next_u64(Rng),
    {Val rem Bound, Rng1}.

-spec rng_range(rng(), integer(), integer()) -> {integer(), rng()}.
rng_range(Rng, Min, Max) when Max =< Min ->
    {Min, Rng};
rng_range(Rng, Min, Max) ->
    {Offset, Rng1} = rng_int(Rng, Max - Min + 1),
    {Min + Offset, Rng1}.

-spec rng_chance_pct(rng(), integer()) -> {boolean(), rng()}.
rng_chance_pct(Rng, Pct) when Pct =< 0 ->
    {false, Rng};
rng_chance_pct(Rng, Pct) when Pct >= 100 ->
    {true, Rng};
rng_chance_pct(Rng, Pct) ->
    {V, Rng1} = rng_int(Rng, 100),
    {V < Pct, Rng1}.

-spec rng_choose(rng(), [T]) -> {T | undefined, rng()}.
rng_choose(Rng, []) ->
    {undefined, Rng};
rng_choose(Rng, List) when is_list(List) ->
    Len = length(List),
    {Idx, Rng1} = rng_int(Rng, Len),
    {lists:nth(Idx + 1, List), Rng1}.

-spec rng_shuffle(rng(), [T]) -> {[T], rng()}.
rng_shuffle(Rng, []) ->
    {[], Rng};
rng_shuffle(Rng, [Single]) ->
    {[Single], Rng};
rng_shuffle(Rng, List) when is_list(List) ->
    Tuple = list_to_tuple(List),
    Len = tuple_size(Tuple),
    {ShuffledTuple, Rng1} = fisher_yates(Len, Tuple, Rng),
    {tuple_to_list(ShuffledTuple), Rng1}.

fisher_yates(1, Tuple, Rng) ->
    {Tuple, Rng};
fisher_yates(I, Tuple, Rng) ->
    {J0, Rng1} = rng_int(Rng, I),
    J = J0 + 1,
    Vi = element(I, Tuple),
    Vj = element(J, Tuple),
    Tuple1 = setelement(I, setelement(J, Tuple, Vi), Vj),
    fisher_yates(I - 1, Tuple1, Rng1).

%%====================================================================
%% Zero-Dependency JSONL Trace Emitter
%%====================================================================

-spec emitter_stdout() -> emitter().
emitter_stdout() ->
    {spock_dst_emitter, stdout}.

-spec emitter_new(pid() | fun((binary()) -> term())) -> emitter().
emitter_new(Sink) when is_pid(Sink); is_function(Sink, 1) ->
    {spock_dst_emitter, Sink}.

-spec encode_init(map()) -> binary().
encode_init(State) when is_map(State) ->
    iolist_to_binary([<<"{\"state\":">>, encode_json_iodata(State), <<"}">>]).

-spec encode_step(binary() | atom() | string(), map()) -> binary().
encode_step(Action, State) ->
    encode_step(Action, [], State).

-spec encode_step(binary() | atom() | string(), [term()], map()) -> binary().
encode_step(Action, Args, State) when is_list(Args), is_map(State) ->
    ActionBin = to_action_bin(Action),
    iolist_to_binary([
        <<"{\"action\":">>,
        encode_json_string(ActionBin),
        <<",\"args\":">>,
        encode_json_iodata(Args),
        <<",\"state\":">>,
        encode_json_iodata(State),
        <<"}">>
    ]).

-spec emit_init(map()) -> ok.
emit_init(State) when is_map(State) ->
    emit_init(emitter_stdout(), State).

-spec emit_init(emitter(), map()) -> ok.
emit_init(Emitter, State) when is_map(State) ->
    write_line(Emitter, encode_init(State)).

-spec emit_step(binary() | atom() | string(), map()) -> ok.
emit_step(Action, State) when is_map(State) ->
    emit_step(emitter_stdout(), Action, [], State).

-spec emit_step(emitter() | binary() | atom() | string(), [term()] | binary() | atom() | string(), map()) ->
    ok.
emit_step({spock_dst_emitter, _} = Emitter, Action, State) when is_map(State) ->
    emit_step(Emitter, Action, [], State);
emit_step(Action, Args, State) when is_list(Args), is_map(State) ->
    emit_step(emitter_stdout(), Action, Args, State).

-spec emit_step(emitter(), binary() | atom() | string(), [term()], map()) -> ok.
emit_step(Emitter, Action, Args, State) when is_list(Args), is_map(State) ->
    write_line(Emitter, encode_step(Action, Args, State)).

write_line({spock_dst_emitter, stdout}, LineBin) ->
    io:put_chars([LineBin, <<"\n">>]),
    ok;
write_line({spock_dst_emitter, Sink}, LineBin) when is_function(Sink, 1) ->
    _ = Sink(LineBin),
    ok;
write_line({spock_dst_emitter, Device}, LineBin) when is_pid(Device) ->
    io:put_chars(Device, [LineBin, <<"\n">>]),
    ok.

to_action_bin(A) when is_binary(A) -> A;
to_action_bin(A) when is_atom(A) -> atom_to_binary(A, utf8);
to_action_bin(A) when is_list(A) -> list_to_binary(A).

%%====================================================================
%% /dev/spock_ctl Control Plane Client
%%====================================================================

-spec ctl_connect() -> {ok, ctl()} | {error, term()}.
ctl_connect() ->
    ctl_connect(?CTL_PATH).

-spec ctl_connect(binary() | string()) -> {ok, ctl()} | {error, term()}.
ctl_connect(Path) ->
    PathBin = to_path_bin(Path),
    case is_atomvm() of
        true ->
            case atomvm:posix_open(PathBin, [o_rdwr]) of
                {ok, Fd} -> {ok, {spock_dst_ctl, atomvm, Fd}};
                {error, Reason} -> {error, Reason}
            end;
        false ->
            case file:open(PathBin, [read, write, binary, raw]) of
                {ok, Fd} -> {ok, {spock_dst_ctl, otp, Fd}};
                {error, Reason} -> {error, Reason}
            end
    end.

-spec ctl_try_connect() -> ctl() | undefined.
ctl_try_connect() ->
    ctl_try_connect(?CTL_PATH).

-spec ctl_try_connect(binary() | string()) -> ctl() | undefined.
ctl_try_connect(Path) ->
    case ctl_connect(Path) of
        {ok, Ctl} -> Ctl;
        {error, _} -> undefined
    end.

-spec ctl_from_transport(
    fun((binary()) -> ok | {error, term()}),
    fun(() -> {ok, binary()} | eof | {error, term()})
) -> ctl().
ctl_from_transport(WriteFun, ReadFun) ->
    ctl_from_transport(WriteFun, ReadFun, fun() -> ok end).

-spec ctl_from_transport(
    fun((binary()) -> ok | {error, term()}),
    fun(() -> {ok, binary()} | eof | {error, term()}),
    fun(() -> ok | {error, term()})
) -> ctl().
ctl_from_transport(WriteFun, ReadFun, CloseFun) ->
    {spock_dst_ctl, custom, {WriteFun, ReadFun, CloseFun}}.

-spec ctl_close(ctl()) -> ok | {error, term()}.
ctl_close({spock_dst_ctl, atomvm, Fd}) ->
    atomvm:posix_close(Fd);
ctl_close({spock_dst_ctl, otp, Fd}) ->
    file:close(Fd);
ctl_close({spock_dst_ctl, custom, {_W, _R, CloseFun}}) ->
    CloseFun().

-spec ctl_call(ctl(), map()) -> {ok, map()} | {error, term()}.
ctl_call(Ctl, Req) when is_map(Req) ->
    Line = iolist_to_binary([json_encode(Req), <<"\n">>]),
    case ctl_write_all(Ctl, Line) of
        ok ->
            case ctl_read_line(Ctl, <<>>) of
                {ok, RespLine} ->
                    case json_decode(RespLine) of
                        {ok, #{<<"ok">> := true} = Resp} ->
                            {ok, Resp};
                        {ok, Resp} when is_map(Resp) ->
                            {error, maps:get(<<"error">>, Resp, <<"spock_ctl request failed">>)};
                        {ok, Other} ->
                            {error, {invalid_response, Other}};
                        {error, Reason} ->
                            {error, {invalid_json, Reason}}
                    end;
                {error, Reason} ->
                    {error, Reason}
            end;
        {error, Reason} ->
            {error, Reason}
    end.

ctl_write_all({spock_dst_ctl, atomvm, Fd}, Bin) ->
    atomvm_write_loop(Fd, Bin);
ctl_write_all({spock_dst_ctl, otp, Fd}, Bin) ->
    file:write(Fd, Bin);
ctl_write_all({spock_dst_ctl, custom, {WriteFun, _R, _C}}, Bin) ->
    WriteFun(Bin).

atomvm_write_loop(_Fd, <<>>) ->
    ok;
atomvm_write_loop(Fd, Bin) ->
    case atomvm:posix_write(Fd, Bin) of
        {ok, N} when N >= byte_size(Bin) ->
            ok;
        {ok, N} when N > 0 ->
            <<_:N/binary, Rest/binary>> = Bin,
            atomvm_write_loop(Fd, Rest);
        {ok, 0} ->
            {error, short_write};
        {error, Reason} ->
            {error, Reason}
    end.

ctl_read_line(Ctl, Acc) ->
    case ctl_read_chunk(Ctl) of
        {ok, Chunk} ->
            Combined = <<Acc/binary, Chunk/binary>>,
            case split_newline(Combined) of
                {line, Line} -> {ok, Line};
                more -> ctl_read_line(Ctl, Combined)
            end;
        eof ->
            case Acc of
                <<>> -> {error, eof};
                _ -> {ok, Acc}
            end;
        {error, Reason} ->
            {error, Reason}
    end.

ctl_read_chunk({spock_dst_ctl, atomvm, Fd}) ->
    atomvm:posix_read(Fd, 4096);
ctl_read_chunk({spock_dst_ctl, otp, Fd}) ->
    file:read(Fd, 4096);
ctl_read_chunk({spock_dst_ctl, custom, {_W, ReadFun, _C}}) ->
    ReadFun().

split_newline(Bin) ->
    case binary:match(Bin, <<"\n">>) of
        {Pos, 1} ->
            <<Line:Pos/binary, _/binary>> = Bin,
            {line, Line};
        nomatch ->
            more
    end.

-spec ctl_ping(ctl()) -> {ok, map()} | {error, term()}.
ctl_ping(Ctl) ->
    ctl_call(Ctl, #{<<"op">> => <<"ping">>}).

-spec ctl_vfs_power_loss(ctl()) -> {ok, non_neg_integer()} | {error, term()}.
ctl_vfs_power_loss(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"vfs.power_loss">>}) of
        {ok, R} -> {ok, maps:get(<<"power_losses">>, R, 0)};
        Err -> Err
    end.

-spec ctl_vfs_inject_write_err(ctl(), non_neg_integer()) -> ok | {error, term()}.
ctl_vfs_inject_write_err(Ctl, Countdown) ->
    case ctl_call(Ctl, #{<<"op">> => <<"vfs.inject_write_err">>, <<"count">> => Countdown}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_vfs_inject_torn_write(ctl(), non_neg_integer()) -> ok | {error, term()}.
ctl_vfs_inject_torn_write(Ctl, MaxBytes) ->
    case ctl_call(Ctl, #{<<"op">> => <<"vfs.inject_torn_write">>, <<"max_bytes">> => MaxBytes}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_vfs_set_max_bytes(ctl(), non_neg_integer() | null | undefined) -> ok | {error, term()}.
ctl_vfs_set_max_bytes(Ctl, Bytes) ->
    Val = case Bytes of undefined -> null; nil -> null; Other -> Other end,
    case ctl_call(Ctl, #{<<"op">> => <<"vfs.set_max_bytes">>, <<"bytes">> => Val}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_vfs_corrupt_file(ctl(), binary() | string(), non_neg_integer(), non_neg_integer()) ->
    {ok, boolean()} | {error, term()}.
ctl_vfs_corrupt_file(Ctl, Path, Offset, XorMask) ->
    Req = #{
        <<"op">> => <<"vfs.corrupt_file">>,
        <<"path">> => to_path_bin(Path),
        <<"offset">> => Offset,
        <<"xor_mask">> => XorMask
    },
    case ctl_call(Ctl, Req) of
        {ok, R} -> {ok, maps:get(<<"changed">>, R, false)};
        Err -> Err
    end.

-spec ctl_vfs_stats(ctl()) -> {ok, map()} | {error, term()}.
ctl_vfs_stats(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"vfs.stats">>}) of
        {ok, R} ->
            {ok, #{
                writes => maps:get(<<"writes">>, R, 0),
                reads => maps:get(<<"reads">>, R, 0),
                syncs => maps:get(<<"syncs">>, R, 0),
                ioerrs => maps:get(<<"ioerrs">>, R, 0),
                enospc => maps:get(<<"enospc">>, R, 0),
                torn_writes => maps:get(<<"torn_writes">>, R, 0),
                power_losses => maps:get(<<"power_losses">>, R, 0),
                corrupts => maps:get(<<"corrupts">>, R, 0),
                total_bytes => maps:get(<<"total_bytes">>, R, 0),
                dirty_files => maps:get(<<"dirty_files">>, R, 0)
            }};
        Err ->
            Err
    end.

-spec ctl_time_now(ctl()) -> {ok, map()} | {error, term()}.
ctl_time_now(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"time.now">>}) of
        {ok, R} ->
            {ok, #{
                wall_ns => maps:get(<<"wall_ns">>, R, 0),
                wall_ms => maps:get(<<"wall_ms">>, R, 0),
                mono_ns => maps:get(<<"mono_ns">>, R, 0),
                mono_ms => maps:get(<<"mono_ms">>, R, 0),
                warped_ms => maps:get(<<"warped_ms">>, R, 0)
            }};
        Err ->
            Err
    end.

-spec ctl_time_advance_ms(ctl(), non_neg_integer()) -> {ok, non_neg_integer()} | {error, term()}.
ctl_time_advance_ms(Ctl, Ms) ->
    case ctl_call(Ctl, #{<<"op">> => <<"time.advance_ms">>, <<"ms">> => Ms}) of
        {ok, R} -> {ok, maps:get(<<"wall_ms">>, R, 0)};
        Err -> Err
    end.

-spec ctl_time_jump_wall_ms(ctl(), integer()) -> {ok, non_neg_integer()} | {error, term()}.
ctl_time_jump_wall_ms(Ctl, DeltaMs) ->
    case ctl_call(Ctl, #{<<"op">> => <<"time.jump_wall_ms">>, <<"delta_ms">> => DeltaMs}) of
        {ok, R} -> {ok, maps:get(<<"wall_ms">>, R, 0)};
        Err -> Err
    end.

-spec ctl_net_partition_node(ctl(), non_neg_integer(), boolean()) -> ok | {error, term()}.
ctl_net_partition_node(Ctl, Node, Isolated) ->
    case ctl_call(Ctl, #{<<"op">> => <<"net.partition">>, <<"node">> => Node, <<"isolated">> => Isolated}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_net_partition_link(ctl(), non_neg_integer(), non_neg_integer(), boolean(), boolean()) ->
    ok | {error, term()}.
ctl_net_partition_link(Ctl, From, To, Blocked, Asymmetric) ->
    Req = #{
        <<"op">> => <<"net.partition">>,
        <<"from">> => From,
        <<"to">> => To,
        <<"blocked">> => Blocked,
        <<"asymmetric">> => Asymmetric
    },
    case ctl_call(Ctl, Req) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_net_heal(ctl()) -> ok | {error, term()}.
ctl_net_heal(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"net.heal">>}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_net_set_faults(ctl(), non_neg_integer(), non_neg_integer(), non_neg_integer()) ->
    ok | {error, term()}.
ctl_net_set_faults(Ctl, DropPct, ReorderPct, DuplicatePct) ->
    Req = #{
        <<"op">> => <<"net.set_faults">>,
        <<"drop_pct">> => DropPct,
        <<"reorder_pct">> => ReorderPct,
        <<"duplicate_pct">> => DuplicatePct
    },
    case ctl_call(Ctl, Req) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_net_stats(ctl()) -> {ok, map()} | {error, term()}.
ctl_net_stats(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"net.stats">>}) of
        {ok, R} ->
            {ok, #{
                sent => maps:get(<<"sent">>, R, 0),
                dropped => maps:get(<<"dropped">>, R, 0),
                duplicated => maps:get(<<"duplicated">>, R, 0),
                delivered => maps:get(<<"delivered">>, R, 0)
            }};
        Err ->
            Err
    end.

-spec ctl_faults_chaos(ctl(), low | medium | high | binary() | string(), [atom() | binary() | string()]) ->
    {ok, map()} | {error, term()}.
ctl_faults_chaos(Ctl, Intensity, Domains) ->
    Req = #{
        <<"op">> => <<"faults.chaos">>,
        <<"intensity">> => to_action_bin(Intensity),
        <<"domains">> => [to_action_bin(D) || D <- Domains]
    },
    ctl_call(Ctl, Req).

-spec ctl_faults_clear(ctl()) -> ok | {error, term()}.
ctl_faults_clear(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"faults.clear">>}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_trace_enable(ctl(), [atom() | binary() | string()]) -> ok | {error, term()}.
ctl_trace_enable(Ctl, Channels) ->
    Req = #{
        <<"op">> => <<"trace.enable">>,
        <<"channels">> => [to_action_bin(C) || C <- Channels]
    },
    case ctl_call(Ctl, Req) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_trace_disable(ctl()) -> ok | {error, term()}.
ctl_trace_disable(Ctl) ->
    case ctl_call(Ctl, #{<<"op">> => <<"trace.disable">>}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_trace_read(ctl(), atom() | binary() | string() | undefined | null) ->
    {ok, [map()]} | {error, term()}.
ctl_trace_read(Ctl, Channel) ->
    ChVal =
        case Channel of
            undefined -> null;
            nil -> null;
            null -> null;
            Other -> to_action_bin(Other)
        end,
    case ctl_call(Ctl, #{<<"op">> => <<"trace.read">>, <<"channel">> => ChVal}) of
        {ok, R} -> {ok, maps:get(<<"events">>, R, [])};
        Err -> Err
    end.

-spec ctl_snapshot_save(ctl(), binary() | atom() | string()) -> ok | {error, term()}.
ctl_snapshot_save(Ctl, Name) ->
    case ctl_call(Ctl, #{<<"op">> => <<"snapshot.save">>, <<"name">> => to_action_bin(Name)}) of
        {ok, _} -> ok;
        Err -> Err
    end.

-spec ctl_snapshot_restore(ctl(), binary() | atom() | string()) -> ok | {error, term()}.
ctl_snapshot_restore(Ctl, Name) ->
    case ctl_call(Ctl, #{<<"op">> => <<"snapshot.restore">>, <<"name">> => to_action_bin(Name)}) of
        {ok, _} -> ok;
        Err -> Err
    end.

to_path_bin(P) when is_binary(P) -> P;
to_path_bin(P) when is_list(P) -> list_to_binary(P).

%%====================================================================
%% Process-Based Programmable Spy (AtomVM & OTP compatible)
%%====================================================================

-spec spy_start() -> {ok, pid()}.
spy_start() ->
    {ok, spawn(fun() -> spy_loop([], []) end)}.

-spec spy_start_link() -> {ok, pid()}.
spy_start_link() ->
    {ok, spawn_link(fun() -> spy_loop([], []) end)}.

-spec spy_stop(pid()) -> ok.
spy_stop(Spy) when is_pid(Spy) ->
    Ref = make_ref(),
    Spy ! {stop, self(), Ref},
    receive {Ref, ok} -> ok end.

-spec spy_push(pid(), spy_action()) -> ok.
spy_push(Spy, Action) when is_pid(Spy) ->
    spy_rpc(Spy, {push, Action}).

-spec spy_clear_behaviors(pid()) -> ok.
spy_clear_behaviors(Spy) when is_pid(Spy) ->
    spy_rpc(Spy, clear_behaviors).

-spec spy_invoke(pid(), term(), fun((term()) -> R)) -> R.
spy_invoke(Spy, Arg, RealFun) when is_pid(Spy), is_function(RealFun, 1) ->
    Behavior = spy_rpc(Spy, {pop_and_record, Arg}),
    case Behavior of
        {return, Val} -> Val;
        {apply, Fun} -> Fun(Arg);
        call_through -> RealFun(Arg)
    end.

-spec spy_calls(pid()) -> [term()].
spy_calls(Spy) when is_pid(Spy) ->
    spy_rpc(Spy, calls).

-spec spy_call_count(pid()) -> non_neg_integer().
spy_call_count(Spy) when is_pid(Spy) ->
    spy_rpc(Spy, call_count).

-spec spy_reset(pid()) -> ok.
spy_reset(Spy) when is_pid(Spy) ->
    spy_rpc(Spy, reset).

spy_rpc(Spy, Msg) ->
    Ref = make_ref(),
    Spy ! {rpc, self(), Ref, Msg},
    receive {Ref, Reply} -> Reply end.

spy_loop(CallsRev, Queue) ->
    receive
        {rpc, From, Ref, {push, Action}} ->
            From ! {Ref, ok},
            spy_loop(CallsRev, Queue ++ [Action]);
        {rpc, From, Ref, clear_behaviors} ->
            From ! {Ref, ok},
            spy_loop(CallsRev, []);
        {rpc, From, Ref, {pop_and_record, Arg}} ->
            {Action, RestQueue} =
                case Queue of
                    [H | T] -> {H, T};
                    [] -> {call_through, []}
                end,
            From ! {Ref, Action},
            spy_loop([Arg | CallsRev], RestQueue);
        {rpc, From, Ref, calls} ->
            From ! {Ref, lists:reverse(CallsRev)},
            spy_loop(CallsRev, Queue);
        {rpc, From, Ref, call_count} ->
            From ! {Ref, length(CallsRev)},
            spy_loop(CallsRev, Queue);
        {rpc, From, Ref, reset} ->
            From ! {Ref, ok},
            spy_loop([], []);
        {stop, From, Ref} ->
            From ! {Ref, ok},
            ok
    end.

%%====================================================================
%% Process-Based Deterministic Race Barrier (AtomVM & OTP compatible)
%%====================================================================

-spec barrier_start(pos_integer()) -> {ok, pid()}.
barrier_start(Parties) ->
    barrier_start(Parties, #{}).

-spec barrier_start(pos_integer(), map()) -> {ok, pid()}.
barrier_start(Parties, Opts) when is_integer(Parties), Parties > 0, is_map(Opts) ->
    Order = maps:get(order, Opts, fifo),
    {ok, spawn(fun() -> barrier_loop(Parties, Order, 0, []) end)}.

-spec barrier_start_link(pos_integer()) -> {ok, pid()}.
barrier_start_link(Parties) ->
    barrier_start_link(Parties, #{}).

-spec barrier_start_link(pos_integer(), map()) -> {ok, pid()}.
barrier_start_link(Parties, Opts) when is_integer(Parties), Parties > 0, is_map(Opts) ->
    Order = maps:get(order, Opts, fifo),
    {ok, spawn_link(fun() -> barrier_loop(Parties, Order, 0, []) end)}.

-spec barrier_arrive(pid()) -> ok.
barrier_arrive(Barrier) ->
    barrier_arrive(Barrier, self(), infinity).

-spec barrier_arrive(pid(), term()) -> ok.
barrier_arrive(Barrier, PartyId) ->
    barrier_arrive(Barrier, PartyId, infinity).

-spec barrier_arrive(pid(), term(), timeout()) -> ok | {error, timeout}.
barrier_arrive(Barrier, PartyId, Timeout) when is_pid(Barrier) ->
    Ref = make_ref(),
    Barrier ! {arrive, self(), Ref, PartyId},
    receive
        {barrier_release, Ref} -> ok
    after Timeout ->
        Barrier ! {cancel, Ref},
        {error, timeout}
    end.

-spec barrier_stats(pid()) -> map().
barrier_stats(Barrier) when is_pid(Barrier) ->
    Ref = make_ref(),
    Barrier ! {stats, self(), Ref},
    receive {Ref, Stats} -> Stats end.

-spec barrier_stop(pid()) -> ok.
barrier_stop(Barrier) when is_pid(Barrier) ->
    Ref = make_ref(),
    Barrier ! {stop, self(), Ref},
    receive {Ref, ok} -> ok end.

barrier_loop(Parties, Order, Rounds, Waiters) ->
    receive
        {arrive, Pid, Ref, PartyId} ->
            Waiters1 = [{Pid, Ref, PartyId} | Waiters],
            case length(Waiters1) >= Parties of
                true ->
                    Ordered = order_waiters(lists:reverse(Waiters1), Order, Rounds),
                    lists:foreach(
                        fun({WPid, WRef, _}) -> WPid ! {barrier_release, WRef} end,
                        Ordered
                    ),
                    barrier_loop(Parties, Order, Rounds + 1, []);
                false ->
                    barrier_loop(Parties, Order, Rounds, Waiters1)
            end;
        {cancel, Ref} ->
            Waiters1 = lists:filter(fun({_, WRef, _}) -> WRef =/= Ref end, Waiters),
            barrier_loop(Parties, Order, Rounds, Waiters1);
        {stats, From, Ref} ->
            From ! {Ref, #{parties => Parties, waiting => length(Waiters), rounds => Rounds}},
            barrier_loop(Parties, Order, Rounds, Waiters);
        {stop, From, Ref} ->
            From ! {Ref, ok},
            ok
    end.

order_waiters(Fifo, fifo, _Round) ->
    Fifo;
order_waiters(Fifo, reverse, _Round) ->
    lists:reverse(Fifo);
order_waiters(Fifo, sort_by_id, _Round) ->
    lists:sort(fun({_, _, IdA}, {_, _, IdB}) -> IdA =< IdB end, Fifo);
order_waiters(Fifo, {seed, Seed}, Round) ->
    Rng = rng_from_seed(Seed + Round),
    {Shuffled, _} = rng_shuffle(Rng, Fifo),
    Shuffled;
order_waiters(Fifo, ExplicitIds, _Round) when is_list(ExplicitIds) ->
    IndexMap = index_list(ExplicitIds, 0, #{}),
    DefaultIdx = length(ExplicitIds),
    lists:sort(
        fun({_, _, IdA}, {_, _, IdB}) ->
            maps:get(IdA, IndexMap, DefaultIdx) =< maps:get(IdB, IndexMap, DefaultIdx)
        end,
        Fifo
    );
order_waiters(Fifo, _, _Round) ->
    Fifo.

index_list([], _Idx, Acc) -> Acc;
index_list([H | T], Idx, Acc) -> index_list(T, Idx + 1, Acc#{H => Idx}).

%%====================================================================
%% Zero-Dependency RFC 8259 JSON Encoder & Decoder (AtomVM & OTP)
%%====================================================================

-spec json_encode(term()) -> binary().
json_encode(Term) ->
    iolist_to_binary(encode_json_iodata(Term)).

encode_json_iodata(true) -> <<"true">>;
encode_json_iodata(false) -> <<"false">>;
encode_json_iodata(null) -> <<"null">>;
encode_json_iodata(nil) -> <<"null">>;
encode_json_iodata(undefined) -> <<"null">>;
encode_json_iodata(Int) when is_integer(Int) -> integer_to_binary(Int);
encode_json_iodata(Float) when is_float(Float) -> float_to_binary(Float, [short]);
encode_json_iodata(Bin) when is_binary(Bin) -> encode_json_string(Bin);
encode_json_iodata(Atom) when is_atom(Atom) -> encode_json_string(atom_to_binary(Atom, utf8));
encode_json_iodata(List) when is_list(List) ->
    [<<"[">>, join_iodata([encode_json_iodata(E) || E <- List], <<",">>), <<"]">>];
encode_json_iodata(Map) when is_map(Map) ->
    Pairs = [
        {key_to_bin(K), V}
        || {K, V} <- maps:to_list(Map), K =/= '__struct__'
    ],
    Sorted = lists:sort(fun({K1, _}, {K2, _}) -> K1 =< K2 end, Pairs),
    Entries = [
        [encode_json_string(K), <<":">>, encode_json_iodata(V)]
        || {K, V} <- Sorted
    ],
    [<<"{">>, join_iodata(Entries, <<",">>), <<"}">>].

key_to_bin(K) when is_binary(K) -> K;
key_to_bin(K) when is_atom(K) -> atom_to_binary(K, utf8);
key_to_bin(K) when is_integer(K) -> integer_to_binary(K);
key_to_bin(K) when is_list(K) -> list_to_binary(K).

join_iodata([], _Sep) -> [];
join_iodata([Only], _Sep) -> [Only];
join_iodata([H | T], Sep) -> [H | [[Sep, E] || E <- T]].

encode_json_string(Bin) ->
    [<<"\"">>, escape_json_bytes(Bin, <<>>), <<"\"">>].

escape_json_bytes(<<>>, Acc) ->
    Acc;
escape_json_bytes(<<"\"", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\\"">>);
escape_json_bytes(<<"\\", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\\\">>);
escape_json_bytes(<<"\b", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\b">>);
escape_json_bytes(<<"\f", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\f">>);
escape_json_bytes(<<"\n", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\n">>);
escape_json_bytes(<<"\r", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\r">>);
escape_json_bytes(<<"\t", Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, "\\t">>);
escape_json_bytes(<<C, Rest/binary>>, Acc) when C < 32 ->
    Hi = hex_digit(C bsr 4),
    Lo = hex_digit(C band 15),
    escape_json_bytes(Rest, <<Acc/binary, "\\u00", Hi, Lo>>);
escape_json_bytes(<<C, Rest/binary>>, Acc) ->
    escape_json_bytes(Rest, <<Acc/binary, C>>).

hex_digit(D) when D < 10 -> $0 + D;
hex_digit(D) -> $a + (D - 10).

-spec json_decode(binary() | string()) -> {ok, term()} | {error, term()}.
json_decode(Str) when is_list(Str) ->
    json_decode(list_to_binary(Str));
json_decode(Bin) when is_binary(Bin) ->
    case parse_value(skip_ws(Bin)) of
        {ok, Val, Rest} ->
            case skip_ws(Rest) of
                <<>> -> {ok, Val};
                Trailing -> {error, {trailing_bytes, Trailing}}
            end;
        {error, Reason} ->
            {error, Reason}
    end.

skip_ws(<<C, Rest/binary>>) when C =:= $\s; C =:= $\t; C =:= $\n; C =:= $\r ->
    skip_ws(Rest);
skip_ws(Bin) ->
    Bin.

parse_value(<<"{", Rest/binary>>) ->
    parse_object_start(skip_ws(Rest));
parse_value(<<"[", Rest/binary>>) ->
    parse_array_start(skip_ws(Rest));
parse_value(<<"\"", Rest/binary>>) ->
    parse_string(Rest, <<>>);
parse_value(<<"true", Rest/binary>>) ->
    {ok, true, Rest};
parse_value(<<"false", Rest/binary>>) ->
    {ok, false, Rest};
parse_value(<<"null", Rest/binary>>) ->
    {ok, null, Rest};
parse_value(<<C, _/binary>> = Bin) when C =:= $-; (C >= $0 andalso C =< $9) ->
    parse_number(Bin);
parse_value(Other) ->
    {error, {unexpected_token, Other}}.

parse_object_start(<<"}", Rest/binary>>) ->
    {ok, #{}, Rest};
parse_object_start(Bin) ->
    parse_object_pairs(Bin, #{}).

parse_object_pairs(<<"\"", Rest/binary>>, Acc) ->
    case parse_string(Rest, <<>>) of
        {ok, Key, Rest1} ->
            case skip_ws(Rest1) of
                <<":", Rest2/binary>> ->
                    case parse_value(skip_ws(Rest2)) of
                        {ok, Val, Rest3} ->
                            Acc1 = Acc#{Key => Val},
                            case skip_ws(Rest3) of
                                <<",", Rest4/binary>> ->
                                    parse_object_pairs(skip_ws(Rest4), Acc1);
                                <<"}", Rest4/binary>> ->
                                    {ok, Acc1, Rest4};
                                Other ->
                                    {error, {expected_comma_or_brace, Other}}
                            end;
                        Err ->
                            Err
                    end;
                Other ->
                    {error, {expected_colon, Other}}
            end;
        Err ->
            Err
    end;
parse_object_pairs(Other, _Acc) ->
    {error, {expected_object_key, Other}}.

parse_array_start(<<"]", Rest/binary>>) ->
    {ok, [], Rest};
parse_array_start(Bin) ->
    parse_array_elems(Bin, []).

parse_array_elems(Bin, Acc) ->
    case parse_value(Bin) of
        {ok, Val, Rest} ->
            Acc1 = [Val | Acc],
            case skip_ws(Rest) of
                <<",", Rest1/binary>> ->
                    parse_array_elems(skip_ws(Rest1), Acc1);
                <<"]", Rest1/binary>> ->
                    {ok, lists:reverse(Acc1), Rest1};
                Other ->
                    {error, {expected_comma_or_bracket, Other}}
            end;
        Err ->
            Err
    end.

parse_string(<<"\"", Rest/binary>>, Acc) ->
    {ok, Acc, Rest};
parse_string(<<"\\\"", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\"">>);
parse_string(<<"\\\\", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\\">>);
parse_string(<<"\\/", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "/">>);
parse_string(<<"\\b", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\b">>);
parse_string(<<"\\f", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\f">>);
parse_string(<<"\\n", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\n">>);
parse_string(<<"\\r", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\r">>);
parse_string(<<"\\t", Rest/binary>>, Acc) ->
    parse_string(Rest, <<Acc/binary, "\t">>);
parse_string(<<"\\u", A, B, C, D, Rest/binary>>, Acc) ->
    case parse_hex4(A, B, C, D) of
        {ok, Cp} when Cp >= 16#D800, Cp =< 16#DBFF ->
            case Rest of
                <<"\\u", E, F, G, H, Rest2/binary>> ->
                    case parse_hex4(E, F, G, H) of
                        {ok, Low} when Low >= 16#DC00, Low =< 16#DFFF ->
                            Full = 16#10000 + ((Cp - 16#D800) bsl 10) + (Low - 16#DC00),
                            parse_string(Rest2, <<Acc/binary, Full/utf8>>);
                        _ ->
                            {error, invalid_surrogate_pair}
                    end;
                _ ->
                    {error, unpaired_surrogate}
            end;
        {ok, Cp} ->
            parse_string(Rest, <<Acc/binary, Cp/utf8>>);
        error ->
            {error, invalid_unicode_escape}
    end;
parse_string(<<C, Rest/binary>>, Acc) when C >= 32 ->
    parse_string(Rest, <<Acc/binary, C>>);
parse_string(Other, _Acc) ->
    {error, {invalid_string, Other}}.

parse_hex4(A, B, C, D) ->
    case {hex_val(A), hex_val(B), hex_val(C), hex_val(D)} of
        {{ok, V1}, {ok, V2}, {ok, V3}, {ok, V4}} ->
            {ok, (V1 bsl 12) bor (V2 bsl 8) bor (V3 bsl 4) bor V4};
        _ ->
            error
    end.

hex_val(C) when C >= $0, C =< $9 -> {ok, C - $0};
hex_val(C) when C >= $a, C =< $f -> {ok, C - $a + 10};
hex_val(C) when C >= $A, C =< $F -> {ok, C - $A + 10};
hex_val(_) -> error.

parse_number(Bin) ->
    {NumBin, IsFloat, Rest} = scan_number(Bin, <<>>, false),
    try
        Val =
            case IsFloat of
                true -> binary_to_float(ensure_float_dot(NumBin));
                false -> binary_to_integer(NumBin)
            end,
        {ok, Val, Rest}
    catch
        _:_ -> {error, {invalid_number, NumBin}}
    end.

scan_number(<<C, Rest/binary>>, Acc, IsFloat) when
    (C >= $0 andalso C =< $9); C =:= $-; C =:= $+
->
    scan_number(Rest, <<Acc/binary, C>>, IsFloat);
scan_number(<<C, Rest/binary>>, Acc, _IsFloat) when C =:= $.; C =:= $e; C =:= $E ->
    scan_number(Rest, <<Acc/binary, C>>, true);
scan_number(Rest, Acc, IsFloat) ->
    {Acc, IsFloat, Rest}.

%% Erlang's binary_to_float/1 requires a decimal point before exponent (e.g. "1e5" -> "1.0e5").
ensure_float_dot(Bin) ->
    case binary:match(Bin, <<".">>) of
        {_, _} ->
            Bin;
        nomatch ->
            case binary:match(Bin, [<<"e">>, <<"E">>]) of
                {Pos, 1} ->
                    <<Pre:Pos/binary, Post/binary>> = Bin,
                    <<Pre/binary, ".0", Post/binary>>;
                nomatch ->
                    <<Bin/binary, ".0">>
            end
    end.
