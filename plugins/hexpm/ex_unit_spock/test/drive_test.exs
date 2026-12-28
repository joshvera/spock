defmodule Spock.DriveTest do
  use ExUnit.Case, async: true

  defmodule CounterDriver do
    @behaviour Spock.Drive

    @impl true
    def reset(%{seed: seed, faults: faults}) do
      {:ok, %{n: 0, seed: seed, faults: faults}, %{n: 0}}
    end

    @impl true
    def step(%{n: n} = st, "inc", [delta]), do: {:ok, %{st | n: n + delta}, %{n: n + delta}}
    def step(%{n: n} = st, "inc", []), do: {:ok, %{st | n: n + 1}, %{n: n + 1}}
    def step(%{n: 0}, "dec", _args), do: {:error, :underflow}
    def step(%{n: n} = st, "dec", _args), do: {:ok, %{st | n: n - 1}, %{n: n - 1}}
  end

  defp run_session(lines, serve_fn) do
    input_text = Enum.map_join(lines, "\n", & &1) <> "\n"
    {:ok, io_in} = StringIO.open(input_text)
    {:ok, io_out} = StringIO.open("")

    :ok = serve_fn.(io_in, io_out)

    {_in, output} = StringIO.contents(io_out)
    StringIO.close(io_in)
    StringIO.close(io_out)

    output
    |> String.split("\n", trim: true)
    |> Enum.map(&JSON.decode!/1)
  end

  test "callback API strips State:: prefix, supports snapshot, and handles quit" do
    lines = [
      ~s({"op":"reset","run":0,"seed":42,"faults":{"drop":10}}),
      ~s({"op":"step","action":"State::reserve","args":[]}),
      ~s({"op":"step","action":"State::cancel","args":[]}),
      ~s({"op":"quit"})
    ]

    replies =
      run_session(lines, fn io_in, io_out ->
        Spock.Drive.serve(
          input: io_in,
          output: io_out,
          silence_logger: false,
          reset: fn %{seed: 42, faults: %{"drop" => 10}} -> %{free: 2, held: 0, internal: true} end,
          step: fn
            %{free: f, held: h} = st, "reserve" when f > 0 ->
              {:ok, %{st | free: f - 1, held: h + 1}}

            %{free: f, held: h} = st, "cancel" when h > 0 ->
              {:ok, %{st | free: f + 1, held: h - 1}}

            _st, other ->
              {:error, "unexpected #{other}"}
          end,
          snapshot: fn %{free: f, held: h} -> %{free: f, held: h} end
        )
      end)

    assert replies == [
             %{"state" => %{"free" => 2, "held" => 0}},
             %{"state" => %{"free" => 1, "held" => 1}},
             %{"state" => %{"free" => 2, "held" => 0}}
           ]
  end

  test "behaviour module API handles args, errors, and stays alive across errors" do
    lines = [
      ~s({"op":"step","action":"State::inc","args":[]}),
      ~s({"op":"reset","run":0,"seed":7,"faults":{}}),
      ~s({"op":"step","action":"State::dec","args":[]}),
      ~s({"op":"step","action":"State::inc","args":[3]}),
      ~s({"op":"step","action":"State::dec","args":[]}),
      ~s(not valid json),
      ~s({"op":"bogus"}),
      ~s({"op":"quit"})
    ]

    replies =
      run_session(lines, fn io_in, io_out ->
        Spock.drive(CounterDriver, input: io_in, output: io_out, silence_logger: false)
      end)

    assert [
             %{"error" => "step called before reset"},
             %{"state" => %{"n" => 0}},
             %{"error" => "underflow"},
             %{"state" => %{"n" => 3}},
             %{"state" => %{"n" => 2}},
             %{"error" => "invalid JSON:" <> _},
             %{"error" => "unknown op: \"bogus\""}
           ] = replies
  end

  test "rescues raised exceptions into structured error replies and preserves state" do
    lines = [
      ~s({"op":"reset","run":0,"seed":0}),
      ~s({"op":"step","action":"State::boom","args":[]}),
      ~s({"op":"step","action":"State::ok","args":[]}),
      ~s({"op":"quit"})
    ]

    replies =
      run_session(lines, fn io_in, io_out ->
        Spock.Drive.serve(
          input: io_in,
          output: io_out,
          silence_logger: false,
          reset: fn _ctx -> %{n: 1} end,
          step: fn
            _st, "boom", _args -> raise "kaboom"
            %{n: n}, "ok", _args -> %{n: n + 1}
          end
        )
      end)

    assert replies == [
             %{"state" => %{"n" => 1}},
             %{"error" => "kaboom"},
             %{"state" => %{"n" => 2}}
           ]
  end

  test "strip_prefix: false preserves qualified action names" do
    lines = [
      ~s({"op":"reset","run":0,"seed":0}),
      ~s({"op":"step","action":"State::reserve","args":[]}),
      ~s({"op":"quit"})
    ]

    replies =
      run_session(lines, fn io_in, io_out ->
        Spock.Drive.serve(
          input: io_in,
          output: io_out,
          silence_logger: false,
          strip_prefix: false,
          reset: fn _ctx -> %{seen: nil} end,
          step: fn _st, action, _args -> %{seen: action} end
        )
      end)

    assert replies == [
             %{"state" => %{"seen" => nil}},
             %{"state" => %{"seen" => "State::reserve"}}
           ]
  end
end
