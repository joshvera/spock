-module(spock_tests).

-include_lib("eunit/include/eunit.hrl").
-include_lib("spock/include/spock.hrl").

spec_path() ->
    TestDir = filename:dirname(?FILE),
    filename:absname(filename:join([TestDir, "..", "examples", "stock_ledger", "spec", "stock_ledger.spock"])).

%% Simulated production module emitting via spock:emit_* (bridges to :telemetry when running).
ledger_new(Free) ->
    S = #{free => Free, held => 0},
    spock:emit_init(S),
    S.

ledger_reserve(#{free := F, held := H}) ->
    S = #{free => F - 1, held => H + 1},
    spock:emit_step(<<"reserve">>, S),
    S.

ledger_cancel(#{free := F, held := H}, DropCredit) ->
    NewFree = case DropCredit of true -> F; false -> F + 1 end,
    S = #{free => NewFree, held => H - 1},
    spock:emit_step(<<"cancel">>, S),
    S.

macro_healthy_run_passes_strict_defaults_test() ->
    Report = ?SPOCK(spec_path(), <<"conserved">>, fun() ->
        L0 = ledger_new(2),
        L1 = ledger_reserve(L0),
        ledger_cancel(L1, false)
    end),
    ?assertEqual(3, maps:get(matched, Report)),
    ?assertEqual(3, maps:get(states, Report)).

macro_strict_default_rejects_partial_coverage_test() ->
    ?assertError(
        {spock_conformance_error, _, #{exit_code := 16}},
        ?SPOCK(spec_path(), <<"conserved">>, fun() ->
            L0 = ledger_new(2),
            ledger_reserve(L0)
        end)
    ),
    %% Opting out with partial => true lets a partial scenario pass.
    Report = ?SPOCK(spec_path(), <<"conserved">>, #{partial => true}, fun() ->
        L0 = ledger_new(2),
        ledger_reserve(L0)
    end),
    ?assertEqual(2, maps:get(matched, Report)).

macro_dropped_credit_diverges_at_line_3_test() ->
    ?assertError(
        {spock_conformance_error, _, #{exit_code := 14, outcome := #{<<"kind">> := <<"diverges">>, <<"line">> := 3}}},
        ?SPOCK(spec_path(), <<"conserved">>, fun() ->
            L0 = ledger_new(2),
            L1 = ledger_reserve(L0),
            ledger_cancel(L1, true)
        end)
    ).

spawned_child_processes_route_to_owning_test_test() ->
    %% Parallel test processes must not cross-contaminate, while spawned
    %% children inherit their parent test's collector via OTP parent/callers.
    Self = self(),
    Spec = spec_path(),
    spawn_test(Self, p1, fun() ->
        P1Self = self(),
        Res = ?SPOCK(Spec, <<"conserved">>, fun() ->
            L0 = ledger_new(2),
            Child = spawn_link(fun() ->
                L1 = ledger_reserve(L0),
                P1Self ! {child_done, L1}
            end),
            receive {child_done, L1} ->
                _ = Child,
                ledger_cancel(L1, false)
            end
        end),
        maps:get(matched, Res)
    end),
    spawn_test(Self, p2, fun() ->
        Res = ?SPOCK(Spec, <<"conserved">>, fun() ->
            L0 = ledger_new(2),
            L1 = ledger_reserve(L0),
            ledger_cancel(L1, false)
        end),
        maps:get(matched, Res)
    end),
    receive {p1, {ok, M1}} -> ?assertEqual(3, M1); {p1, Err1} -> ?assertEqual(ok, Err1) after 5000 -> ?assert(false) end,
    receive {p2, {ok, M2}} -> ?assertEqual(3, M2); {p2, Err2} -> ?assertEqual(ok, Err2) after 5000 -> ?assert(false) end.

spawn_test(Parent, Tag, Fun) ->
    spawn(fun() ->
        Reply =
            try
                {ok, Fun()}
            catch
                Class:Reason -> {error, Class, Reason}
            end,
        Parent ! {Tag, Reply}
    end).

lost_unit_expect_does_not_mask_invariant_violation_test() ->
    T = spock:step(
        spock:step(spock:new(#{free => 2, held => 0}), <<"reserve">>, #{free => 1, held => 1}, []),
        <<"cancel">>,
        #{free => 1, held => 0},
        []
    ),
    {ok, Report} = spock:check(T, spec_path(), #{model => <<"lost_unit">>}),
    ?assertEqual(12, maps:get(exit_code, Report)),
    ?assertEqual(<<"invariant">>, maps:get(<<"kind">>, maps:get(outcome, Report))).

explicit_trace_builder_sanitizes_non_json_terms_test() ->
    T0 = spock:new(#{
        free => 2,
        held => 0,
        pid => self(),
        ref => make_ref(),
        nested_struct => #{'__struct__' => 'Elixir.SomeStruct', x => 1}
    }),
    T1 = spock:step(T0, <<"reserve">>, #{free => 1, held => 1, extra_tuple => {a, b}}, []),
    T2 = spock:step(T1, <<"cancel">>, #{free => 2, held => 0}),
    Report = spock:assert_conforms(T2, spec_path(), #{model => <<"conserved">>}),
    ?assertEqual(true, spock:matches(Report)),
    ?assertEqual(3, maps:get(matched, Report)).

missing_binary_returns_protocol_error_test() ->
    T = spock:new(#{free => 2, held => 0}),
    ?assertMatch(
        {error, {protocol_error, _}},
        spock:check(T, spec_path(), #{model => <<"conserved">>, spock_bin => "/nonexistent/spock"})
    ).

init_and_gen_event_bridge_test() ->
    {ok, Mgr} = gen_event:start_link(),
    try
        Report = ?SPOCK(
            spec_path(),
            <<"conserved">>,
            #{init => #{free => 2, held => 0}, gen_event => Mgr},
            fun() ->
                %% RabbitMQ-style #event{} record with non-JSON terms (pid, ref)
                gen_event:sync_notify(
                    Mgr,
                    {event, reserve, [{free, 1}, {held, 1}, {pid, self()}, {ref, make_ref()}], none, 0}
                ),
                gen_event:sync_notify(
                    Mgr,
                    {event, cancel, #{free => 2, held => 0, extra_pid => self()}, none, 0}
                )
            end
        ),
        ?assertEqual(true, spock:matches(Report)),
        ?assertEqual(3, maps:get(matched, Report))
    after
        gen_event:stop(Mgr)
    end.

fields_false_action_only_test() ->
    Report = ?SPOCK(
        spec_path(),
        <<"conserved">>,
        #{init => #{}, fields => false},
        fun() ->
            spock:emit_step(<<"reserve">>, #{}),
            spock:emit_step(<<"cancel">>, #{})
        end
    ),
    ?assertEqual(true, spock:matches(Report)).

runner_build_args_daemon_and_socket_test() ->
    Args1 = spock_runner:build_args("/tmp/a.spock", #{model => <<"m">>, daemon => true, socket => "/tmp/spockd.sock"}),
    ?assert(lists:member("--daemon", Args1)),
    ?assert(lists:member("--socket", Args1)),
    ?assert(lists:member("/tmp/spockd.sock", Args1)),
    Args2 = spock_runner:build_args("/tmp/a.spock", #{daemon => false}),
    ?assert(lists:member("--no-daemon", Args2)),
    ?assertNot(lists:member("--daemon", Args2)).

daemon_false_option_passes_trace_check_test() ->
    Report = ?SPOCK(spec_path(), <<"conserved">>, #{daemon => false}, fun() ->
        L0 = ledger_new(2),
        L1 = ledger_reserve(L0),
        ledger_cancel(L1, false)
    end),
    ?assertEqual(true, spock:matches(Report)).

drive_protocol_stateful_loop_test() ->
    Self = self(),
    Inputs = [
        <<"{\"op\":\"reset\",\"run\":0,\"seed\":42,\"faults\":{\"drop\":10}}\n">>,
        <<"{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[]}\n">>,
        <<"{\"op\":\"step\",\"action\":\"cancel\",\"args\":[]}\n">>,
        <<"{\"op\":\"step\",\"action\":\"State::cancel\",\"args\":[]}\n">>,
        <<"{\"op\":\"step\",\"action\":\"State::boom\",\"args\":[]}\n">>,
        <<"{\"op\":\"quit\"}\n">>
    ],
    put(test_drive_in, Inputs),
    put(test_drive_out, []),
    ReadLine = fun() ->
        case get(test_drive_in) of
            [] -> eof;
            [H | T] -> put(test_drive_in, T), H
        end
    end,
    WriteLine = fun(Bin) ->
        put(test_drive_out, [Bin | get(test_drive_out)]),
        ok
    end,
    Callbacks = #{
        reset => fun(#{run := 0, seed := 42, faults := #{<<"drop">> := 10}}) ->
            S = #{free => 2, held => 0, pid => self()},
            {ok, S, #{free => 2, held => 0}}
        end,
        step => fun
            (<<"reserve">>, [], #{free := F, held := H}) when F > 0 ->
                S = #{free => F - 1, held => H + 1},
                {ok, S, S};
            (<<"cancel">>, [], #{free := F, held := H}) when H > 0 ->
                S = #{free => F + 1, held => H - 1},
                {ok, S, S};
            (<<"cancel">>, [], _S) ->
                {error, nothing_held};
            (<<"boom">>, [], _S) ->
                error(kaboom)
        end,
        quit => fun(FinalCtx) ->
            Self ! {drive_quit, FinalCtx},
            ok
        end
    },
    ok = spock:drive(Callbacks, #{read_line => ReadLine, write_line => WriteLine}),
    Outputs = [json:decode(L) || L <- lists:reverse(get(test_drive_out))],
    ?assertEqual(
        [
            #{<<"state">> => #{<<"free">> => 2, <<"held">> => 0}},
            #{<<"state">> => #{<<"free">> => 1, <<"held">> => 1}},
            #{<<"state">> => #{<<"free">> => 2, <<"held">> => 0}},
            #{<<"error">> => <<"nothing_held">>},
            #{<<"error">> => <<"{error,kaboom}">>}
        ],
        Outputs
    ),
    receive
        {drive_quit, #{free := 2, held := 0}} -> ok
    after 1000 ->
        ?assert(false)
    end.

drive_strip_prefix_false_and_arity_variants_test() ->
    Callbacks = #{
        reset => fun() -> #{free => 2, held => 0} end,
        step => fun(Action, Args) -> #{action_seen => Action, argc => erlang:length(Args)} end
    },
    {reply, R0, Ctx0} = spock_drive:handle_line(<<"{\"op\":\"reset\"}">>, undefined, Callbacks, #{strip_prefix => false}),
    ?assertEqual(#{<<"state">> => #{<<"free">> => 2, <<"held">> => 0}}, R0),
    {reply, R1, _Ctx1} = spock_drive:handle_line(
        <<"{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[1,2]}">>,
        Ctx0,
        Callbacks,
        #{strip_prefix => false}
    ),
    ?assertEqual(#{<<"state">> => #{<<"action_seen">> => <<"State::reserve">>, <<"argc">> => 2}}, R1),
    {quit, _} = spock_drive:handle_line(<<"{\"op\":\"quit\"}">>, Ctx0, Callbacks).
