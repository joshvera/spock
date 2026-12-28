defmodule DstLeaseTest do
  use ExUnit.Case, async: true

  alias Spock.Dst.{Emitter, Rng}

  @spec_path Path.expand("../spec/beam_lease.spock", __DIR__)

  test "multi-process lease simulation conforms to beam_lease across multiple seeds on OTP" do
    for seed <- 0..4 do
      {:ok, io} = StringIO.open("")

      :ok =
        DstLease.Sim.run(
          bug_mode: false,
          steps: 40,
          rng: Rng.from_seed(seed),
          emitter: Emitter.new(io),
          ttl_ms: 8,
          sleep_ms: 12
        )

      {_in, ndjson} = StringIO.contents(io)
      report = Spock.assert_conforms(ndjson, @spec_path, model: "beam_lease", partial: true)
      assert report.exit_code == 0
    end
  end

  test "buggy lease-steal mode diverges from beam_lease spec on OTP" do
    {:ok, io} = StringIO.open("")

    :ok =
      DstLease.Sim.run(
        bug_mode: true,
        steps: 40,
        rng: Rng.from_seed(0),
        emitter: Emitter.new(io),
        ttl_ms: 100,
        sleep_ms: 120
      )

    {_in, ndjson} = StringIO.contents(io)
    assert {:ok, report} = Spock.check(ndjson, @spec_path, model: "beam_lease")
    assert report.exit_code in [12, 14]
  end
end
