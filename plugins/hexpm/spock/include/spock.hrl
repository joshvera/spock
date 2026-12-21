-ifndef(SPOCK_HRL).
-define(SPOCK_HRL, true).

%% Execute Fun while collecting trace events (via :telemetry or spock:emit_*),
%% then assert conformance against Spec and Model with strict coverage defaults
%% (require_all_actions => true, require_all_fields => true, max_stutters => 0).
-define(SPOCK(Spec, Model, Fun),
    spock:expect((Spec), (Model), #{}, (Fun))
).

%% Same as ?SPOCK/3 with explicit options (e.g. #{partial => true},
%% #{daemon => true}, or #{telemetry => [[ledger, init], [ledger, reserve]]}).
-define(SPOCK(Spec, Model, Opts, Fun),
    spock:expect((Spec), (Model), (Opts), (Fun))
).

-endif.
