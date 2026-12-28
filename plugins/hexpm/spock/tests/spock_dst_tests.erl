-module(spock_dst_tests).

-include_lib("eunit/include/eunit.hrl").

json_roundtrip_test() ->
    Input = #{
        <<"ok">> => true,
        <<"flag">> => false,
        <<"nothing">> => null,
        <<"neg">> => -42,
        <<"big">> => 1735689601000000000,
        <<"flt">> => 1.5,
        <<"str">> => <<"hello \"world\"\nline2\\end">>,
        <<"arr">> => [1, <<"two">>, #{<<"nested">> => true}]
    },
    Encoded = spock_dst:json_encode(Input),
    ?assertEqual({ok, Input}, spock_dst:json_decode(Encoded)),
    %% Sorted keys guarantee bit-for-bit deterministic JSON output
    ?assertEqual(<<"{\"a\":1,\"b\":2}">>, spock_dst:json_encode(#{b => 2, a => 1})).

json_unicode_and_exponent_decode_test() ->
    ?assertEqual({ok, <<"A">>}, spock_dst:json_decode(<<"\"\\u0041\"">>)),
    ?assertEqual({ok, 1000.0}, spock_dst:json_decode(<<"1e3">>)),
    ?assertMatch({error, _}, spock_dst:json_decode(<<"{\"unterminated\":">>)).

rng_splitmix64_matches_rust_reference_test() ->
    %% Must match Rust spock_trace::dst::Rng::from_seed(42).next_u64() bit-for-bit.
    R0 = spock_dst:rng_from_seed(42),
    {V1, R1} = spock_dst:rng_next_u64(R0),
    ?assertEqual(2949826092126892291, V1),
    {V2, _R2} = spock_dst:rng_next_u64(R1),
    %% Replaying same seed gives identical sequence
    {V1Again, R1Again} = spock_dst:rng_next_u64(spock_dst:rng_from_seed(42)),
    {V2Again, _} = spock_dst:rng_next_u64(R1Again),
    ?assertEqual(V1, V1Again),
    ?assertEqual(V2, V2Again).

rng_helpers_test() ->
    R0 = spock_dst:rng_from_seed(7),
    {N, R1} = spock_dst:rng_int(R0, 5),
    ?assert(N >= 0 andalso N < 5),
    {0, R2} = spock_dst:rng_int(R1, 0),
    {X, R3} = spock_dst:rng_range(R2, 10, 20),
    ?assert(X >= 10 andalso X =< 20),
    {false, R4} = spock_dst:rng_chance_pct(R3, 0),
    {true, R5} = spock_dst:rng_chance_pct(R4, 100),
    {undefined, R6} = spock_dst:rng_choose(R5, []),
    {Picked, R7} = spock_dst:rng_choose(R6, [a, b, c]),
    ?assert(lists:member(Picked, [a, b, c])),
    {Shuffled, _} = spock_dst:rng_shuffle(R7, [1, 2, 3, 4, 5]),
    ?assertEqual([1, 2, 3, 4, 5], lists:sort(Shuffled)),
    %% Deterministic shuffle
    {ShuffledAgain, _} = spock_dst:rng_shuffle(R7, [1, 2, 3, 4, 5]),
    ?assertEqual(Shuffled, ShuffledAgain).

emitter_jsonl_test() ->
    Self = self(),
    Em = spock_dst:emitter_new(fun(Line) -> Self ! {line, Line} end),
    ok = spock_dst:emit_init(Em, #{holder => -1, epoch => 0, held => false}),
    ok = spock_dst:emit_step(Em, <<"BeamLease::acquire">>, [0], #{holder => 0, epoch => 1, held => true}),
    ok = spock_dst:emit_step(Em, <<"BeamLease::advance_time">>, #{holder => -1, epoch => 1, held => false}),
    L1 = receive {line, B1} -> B1 after 1000 -> error(timeout) end,
    L2 = receive {line, B2} -> B2 after 1000 -> error(timeout) end,
    L3 = receive {line, B3} -> B3 after 1000 -> error(timeout) end,
    ?assertEqual(
        <<"{\"state\":{\"epoch\":0,\"held\":false,\"holder\":-1}}">>,
        L1
    ),
    ?assertEqual(
        <<"{\"action\":\"BeamLease::acquire\",\"args\":[0],\"state\":{\"epoch\":1,\"held\":true,\"holder\":0}}">>,
        L2
    ),
    ?assertEqual(
        <<"{\"action\":\"BeamLease::advance_time\",\"args\":[],\"state\":{\"epoch\":1,\"held\":false,\"holder\":-1}}">>,
        L3
    ).

ctl_protocol_roundtrip_test() ->
    Mock = start_mock_ctl(),
    Ctl = spock_dst:ctl_from_transport(
        fun(Bin) -> Mock ! {write, Bin}, ok end,
        fun() ->
            Ref = make_ref(),
            Mock ! {read, self(), Ref},
            receive {Ref, Reply} -> Reply after 1000 -> {error, timeout} end
        end,
        fun() -> Mock ! stop, ok end
    ),
    try
        ?assertMatch({ok, #{<<"host">> := <<"spock-dst-wasm">>}}, spock_dst:ctl_ping(Ctl)),
        ?assertEqual({ok, 1}, spock_dst:ctl_vfs_power_loss(Ctl)),
        ?assertEqual(ok, spock_dst:ctl_vfs_inject_write_err(Ctl, 2)),
        ?assertEqual(ok, spock_dst:ctl_vfs_inject_torn_write(Ctl, 16)),
        ?assertEqual(ok, spock_dst:ctl_vfs_set_max_bytes(Ctl, 4096)),
        ?assertEqual(ok, spock_dst:ctl_vfs_set_max_bytes(Ctl, undefined)),
        ?assertEqual({ok, true}, spock_dst:ctl_vfs_corrupt_file(Ctl, <<"/data.db">>, 4, 255)),
        ?assertMatch({ok, #{writes := 3, power_losses := 1}}, spock_dst:ctl_vfs_stats(Ctl)),
        ?assertMatch({ok, #{wall_ms := 1735689601000, mono_ms := 1000}}, spock_dst:ctl_time_now(Ctl)),
        ?assertEqual({ok, 1735689606000}, spock_dst:ctl_time_advance_ms(Ctl, 5000)),
        ?assertEqual({ok, 1735689605000}, spock_dst:ctl_time_jump_wall_ms(Ctl, -1000)),
        ?assertEqual(ok, spock_dst:ctl_net_partition_node(Ctl, 1, true)),
        ?assertEqual(ok, spock_dst:ctl_net_partition_link(Ctl, 0, 1, true, true)),
        ?assertEqual(ok, spock_dst:ctl_net_heal(Ctl)),
        ?assertEqual(ok, spock_dst:ctl_net_set_faults(Ctl, 10, 20, 5)),
        ?assertMatch({ok, #{sent := 0}}, spock_dst:ctl_net_stats(Ctl)),
        ?assertMatch({ok, #{<<"intensity">> := <<"medium">>}}, spock_dst:ctl_faults_chaos(Ctl, medium, [vfs])),
        ?assertEqual(ok, spock_dst:ctl_faults_clear(Ctl)),
        ?assertEqual(ok, spock_dst:ctl_trace_enable(Ctl, [vfs, clock])),
        ?assertEqual({ok, [#{<<"channel">> => <<"clock">>}]}, spock_dst:ctl_trace_read(Ctl, clock)),
        ?assertEqual(ok, spock_dst:ctl_trace_disable(Ctl)),
        ?assertEqual(ok, spock_dst:ctl_snapshot_save(Ctl, <<"s1">>)),
        ?assertEqual(ok, spock_dst:ctl_snapshot_restore(Ctl, <<"s1">>)),
        ?assertEqual({error, <<"unknown snapshot: missing">>}, spock_dst:ctl_snapshot_restore(Ctl, <<"missing">>))
    after
        ok = spock_dst:ctl_close(Ctl)
    end.

ctl_try_connect_outside_wasm_test() ->
    ?assertEqual(undefined, spock_dst:ctl_try_connect(<<"/nonexistent/spock_ctl">>)).

spy_behaviors_and_recording_test() ->
    {ok, Spy} = spock_dst:spy_start_link(),
    ok = spock_dst:spy_push(Spy, {return, injected_error}),
    ok = spock_dst:spy_push(Spy, call_through),
    ok = spock_dst:spy_push(Spy, {apply, fun(X) -> X * 10 end}),
    Real = fun(X) -> X + 1 end,
    ?assertEqual(injected_error, spock_dst:spy_invoke(Spy, 1, Real)),
    ?assertEqual(3, spock_dst:spy_invoke(Spy, 2, Real)),
    ?assertEqual(30, spock_dst:spy_invoke(Spy, 3, Real)),
    ?assertEqual(5, spock_dst:spy_invoke(Spy, 4, Real)),
    ?assertEqual(4, spock_dst:spy_call_count(Spy)),
    ?assertEqual([1, 2, 3, 4], spock_dst:spy_calls(Spy)),
    ok = spock_dst:spy_reset(Spy),
    ?assertEqual(0, spock_dst:spy_call_count(Spy)),
    ok = spock_dst:spy_stop(Spy).

barrier_cyclic_and_deterministic_order_test() ->
    {ok, Barrier} = spock_dst:barrier_start_link(3, #{order => sort_by_id}),
    Parent = self(),
    lists:foreach(
        fun(Id) ->
            spawn_link(fun() ->
                ok = spock_dst:barrier_arrive(Barrier, Id),
                Parent ! {released, Id},
                ok = spock_dst:barrier_arrive(Barrier, Id),
                Parent ! {released_r2, Id}
            end)
        end,
        [2, 0, 1]
    ),
    R1 = [receive {released, Id} -> Id after 2000 -> error(timeout) end || _ <- [1, 2, 3]],
    R2 = [receive {released_r2, Id} -> Id after 2000 -> error(timeout) end || _ <- [1, 2, 3]],
    ?assertEqual([0, 1, 2], lists:sort(R1)),
    ?assertEqual([0, 1, 2], lists:sort(R2)),
    ?assertMatch(#{parties := 3, waiting := 0, rounds := 2}, spock_dst:barrier_stats(Barrier)),
    ok = spock_dst:barrier_stop(Barrier).

%% In-memory mock /dev/spock_ctl server for unit testing
start_mock_ctl() ->
    spawn_link(fun() -> mock_ctl_loop(#{wall_ms => 1735689601000, power_losses => 0, snaps => #{}}, []) end).

mock_ctl_loop(State, OutQueue) ->
    receive
        {write, Bin} ->
            {ok, Req} = spock_dst:json_decode(string:trim(Bin)),
            {Resp, State1} = handle_mock_op(Req, State),
            RespLine = iolist_to_binary([spock_dst:json_encode(Resp), <<"\n">>]),
            mock_ctl_loop(State1, OutQueue ++ [RespLine]);
        {read, From, Ref} ->
            case OutQueue of
                [Chunk | Rest] ->
                    From ! {Ref, {ok, Chunk}},
                    mock_ctl_loop(State, Rest);
                [] ->
                    From ! {Ref, eof},
                    mock_ctl_loop(State, [])
            end;
        stop ->
            ok
    end.

handle_mock_op(#{<<"op">> := <<"ping">>}, S) ->
    {#{<<"ok">> => true, <<"host">> => <<"spock-dst-wasm">>, <<"version">> => <<"0.17.0">>}, S};
handle_mock_op(#{<<"op">> := <<"vfs.power_loss">>}, #{power_losses := P} = S) ->
    P1 = P + 1,
    {#{<<"ok">> => true, <<"power_losses">> => P1}, S#{power_losses => P1}};
handle_mock_op(#{<<"op">> := <<"vfs.inject_write_err">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"vfs.inject_torn_write">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"vfs.set_max_bytes">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"vfs.corrupt_file">>}, S) ->
    {#{<<"ok">> => true, <<"changed">> => true}, S};
handle_mock_op(#{<<"op">> := <<"vfs.stats">>}, #{power_losses := P} = S) ->
    {#{<<"ok">> => true, <<"writes">> => 3, <<"reads">> => 1, <<"syncs">> => 1, <<"ioerrs">> => 0,
       <<"enospc">> => 0, <<"torn_writes">> => 0, <<"power_losses">> => P, <<"corrupts">> => 0,
       <<"total_bytes">> => 128, <<"dirty_files">> => 0}, S};
handle_mock_op(#{<<"op">> := <<"time.now">>}, #{wall_ms := W} = S) ->
    {#{<<"ok">> => true, <<"wall_ns">> => W * 1000000, <<"wall_ms">> => W,
       <<"mono_ns">> => 1000000000, <<"mono_ms">> => 1000, <<"warped_ms">> => 0}, S};
handle_mock_op(#{<<"op">> := <<"time.advance_ms">>, <<"ms">> := Ms}, #{wall_ms := W} = S) ->
    W1 = W + Ms,
    {#{<<"ok">> => true, <<"wall_ms">> => W1, <<"mono_ms">> => 1000 + Ms}, S#{wall_ms => W1}};
handle_mock_op(#{<<"op">> := <<"time.jump_wall_ms">>, <<"delta_ms">> := D}, #{wall_ms := W} = S) ->
    W1 = W + D,
    {#{<<"ok">> => true, <<"wall_ms">> => W1, <<"mono_ms">> => 1000}, S#{wall_ms => W1}};
handle_mock_op(#{<<"op">> := <<"net.partition">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"net.heal">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"net.set_faults">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"net.stats">>}, S) ->
    {#{<<"ok">> => true, <<"sent">> => 0, <<"dropped">> => 0, <<"duplicated">> => 0, <<"delivered">> => 0}, S};
handle_mock_op(#{<<"op">> := <<"faults.chaos">>, <<"intensity">> := I}, S) ->
    {#{<<"ok">> => true, <<"intensity">> => I}, S};
handle_mock_op(#{<<"op">> := <<"faults.clear">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"trace.enable">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"trace.disable">>}, S) ->
    {#{<<"ok">> => true}, S};
handle_mock_op(#{<<"op">> := <<"trace.read">>}, S) ->
    {#{<<"ok">> => true, <<"events">> => [#{<<"channel">> => <<"clock">>}]}, S};
handle_mock_op(#{<<"op">> := <<"snapshot.save">>, <<"name">> := Name}, #{snaps := Snaps} = S) ->
    {#{<<"ok">> => true, <<"name">> => Name}, S#{snaps => Snaps#{Name => true}}};
handle_mock_op(#{<<"op">> := <<"snapshot.restore">>, <<"name">> := Name}, #{snaps := Snaps} = S) ->
    case maps:is_key(Name, Snaps) of
        true -> {#{<<"ok">> => true, <<"name">> => Name}, S};
        false -> {#{<<"ok">> => false, <<"error">> => <<"unknown snapshot: ", Name/binary>>}, S}
    end.
