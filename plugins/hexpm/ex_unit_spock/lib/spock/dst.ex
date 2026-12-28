defmodule Spock.Dst do
  @moduledoc """
  Deterministic Simulation Testing (DST) guest SDK for BEAM targets running inside
  `spock-dst-wasm` (AtomVM WASI) or standard Elixir/OTP.

  Zero external dependencies (works on AtomVM without `Jason`, `Poison`, `File`,
  `String`, `Agent`, or `GenServer`, and identically on standard Elixir/OTP):

  - `Spock.Dst.Ctl` — client for the `/dev/spock_ctl` host control-plane device
    (VFS fault injection, virtual clocks, network faults, chaos, host tracing, snapshots).
  - `Spock.Dst.Rng` — deterministic PRNG (`:atomvm.random/0` on AtomVM WASI or
    SplitMix64 seeded from `SPOCK_SEED` on OTP, matching `spock_trace::dst::Rng`).
  - `Spock.Dst.Emitter` — zero-dependency JSONL trace emitter (`init/1`, `step/3`).
  - `Spock.Dst.Spy` — process-based programmable spy for BEAM actors.
  - `Spock.Dst.Barrier` — process-based deterministic cyclic race barrier.

  ## Quick start

      alias Spock.Dst.{Ctl, Emitter, Rng}

      rng = Rng.from_env()
      ctl = Ctl.try_connect()
      Emitter.init(%{holder: -1, epoch: 0, held: false})
      {wid, rng} = Rng.int(rng, 3)
      Emitter.step("BeamLease::acquire", [wid], %{holder: wid, epoch: 1, held: true})
      if ctl, do: Ctl.close(ctl)
  """

  @compile {:no_warn_undefined, [:atomvm]}

  import Bitwise

  @ctl_path "/dev/spock_ctl"

  @doc "Path of the deterministic sandbox control-plane character device."
  @spec ctl_path() :: String.t()
  def ctl_path, do: @ctl_path

  @doc "Returns `true` when running inside AtomVM (e.g. `atomvm-wasi.wasm`), `false` on OTP."
  @spec atomvm?() :: boolean()
  def atomvm? do
    try do
      _ = :atomvm.platform()
      true
    catch
      :error, :undef -> false
      _, _ -> false
    end
  end

  @doc "Read `SPOCK_SEED` from the environment as a non-negative integer (default `0`)."
  @spec env_seed(non_neg_integer()) :: non_neg_integer()
  def env_seed(default \\ 0) do
    parse_env_int(~c"SPOCK_SEED", default)
  end

  @doc "Read `SPOCK_STEPS` from the environment as a non-negative integer."
  @spec env_steps(non_neg_integer()) :: non_neg_integer()
  def env_steps(default) do
    parse_env_int(~c"SPOCK_STEPS", default)
  end

  @doc "Read and decode `SPOCK_FAULTS` JSON object from the environment (default `%{}`)."
  @spec env_faults() :: map()
  def env_faults do
    case :os.getenv(~c"SPOCK_FAULTS") do
      false ->
        %{}

      [] ->
        %{}

      chars ->
        case decode_json(:erlang.list_to_binary(chars)) do
          {:ok, map} when is_map(map) -> map
          _ -> %{}
        end
    end
  end

  @doc "Encode an Elixir/Erlang term to a deterministic RFC 8259 JSON binary (sorted object keys)."
  @spec encode_json(term()) :: binary()
  def encode_json(term) do
    :erlang.iolist_to_binary(encode_json_iodata(term))
  end

  @doc "Decode an RFC 8259 JSON binary into Elixir/Erlang terms (string-keyed maps)."
  @spec decode_json(binary() | charlist()) :: {:ok, term()} | {:error, term()}
  def decode_json(str) when is_list(str), do: decode_json(:erlang.list_to_binary(str))

  def decode_json(bin) when is_binary(bin) do
    case parse_value(skip_ws(bin)) do
      {:ok, val, rest} ->
        case skip_ws(rest) do
          <<>> -> {:ok, val}
          trailing -> {:error, {:trailing_bytes, trailing}}
        end

      {:error, reason} ->
        {:error, reason}
    end
  end

  # -- Private environment & JSON helpers (zero stdlib String/JSON dependency) --

  defp parse_env_int(name, default) do
    case :os.getenv(name) do
      false ->
        default

      [] ->
        default

      chars ->
        try do
          :erlang.list_to_integer(trim_ascii(chars))
        catch
          _, _ -> default
        end
    end
  end

  defp trim_ascii([c | rest]) when c in [?\s, ?\t, ?\n, ?\r], do: trim_ascii(rest)
  defp trim_ascii(list), do: :lists.reverse(trim_ascii_lead(:lists.reverse(list)))

  defp trim_ascii_lead([c | rest]) when c in [?\s, ?\t, ?\n, ?\r], do: trim_ascii_lead(rest)
  defp trim_ascii_lead(list), do: list

  @doc false
  def encode_json_iodata(true), do: "true"
  def encode_json_iodata(false), do: "false"
  def encode_json_iodata(nil), do: "null"
  def encode_json_iodata(:null), do: "null"
  def encode_json_iodata(int) when is_integer(int), do: :erlang.integer_to_binary(int)
  def encode_json_iodata(flt) when is_float(flt), do: :erlang.float_to_binary(flt, [:short])
  def encode_json_iodata(bin) when is_binary(bin), do: encode_json_string(bin)

  def encode_json_iodata(atom) when is_atom(atom),
    do: encode_json_string(:erlang.atom_to_binary(atom, :utf8))

  def encode_json_iodata(list) when is_list(list) do
    elems = for e <- list, do: encode_json_iodata(e)
    ["[", join_iodata(elems, ","), "]"]
  end

  def encode_json_iodata(map) when is_map(map) do
    pairs =
      for {k, v} <- :maps.to_list(map), k != :__struct__ do
        {key_to_bin(k), v}
      end

    sorted = :lists.sort(fn {k1, _}, {k2, _} -> k1 <= k2 end, pairs)

    entries =
      for {k, v} <- sorted do
        [encode_json_string(k), ":", encode_json_iodata(v)]
      end

    ["{", join_iodata(entries, ","), "}"]
  end

  @doc false
  def encode_json_string(bin) when is_binary(bin) do
    ["\"", escape_json_bytes(bin, <<>>), "\""]
  end

  defp key_to_bin(k) when is_binary(k), do: k
  defp key_to_bin(k) when is_atom(k), do: :erlang.atom_to_binary(k, :utf8)
  defp key_to_bin(k) when is_integer(k), do: :erlang.integer_to_binary(k)
  defp key_to_bin(k) when is_list(k), do: :erlang.list_to_binary(k)

  defp join_iodata([], _sep), do: []
  defp join_iodata([only], _sep), do: [only]
  defp join_iodata([h | t], sep), do: [h | for(e <- t, do: [sep, e])]

  defp escape_json_bytes(<<>>, acc), do: acc
  defp escape_json_bytes(<<"\"", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\\"">>)
  defp escape_json_bytes(<<"\\", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\\\">>)
  defp escape_json_bytes(<<"\b", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\b">>)
  defp escape_json_bytes(<<"\f", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\f">>)
  defp escape_json_bytes(<<"\n", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\n">>)
  defp escape_json_bytes(<<"\r", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\r">>)
  defp escape_json_bytes(<<"\t", rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, "\\t">>)

  defp escape_json_bytes(<<c, rest::binary>>, acc) when c < 32 do
    hi = hex_digit(c >>> 4)
    lo = hex_digit(c &&& 15)
    escape_json_bytes(rest, <<acc::binary, "\\u00", hi, lo>>)
  end

  defp escape_json_bytes(<<c, rest::binary>>, acc), do: escape_json_bytes(rest, <<acc::binary, c>>)

  defp hex_digit(d) when d < 10, do: ?0 + d
  defp hex_digit(d), do: ?a + (d - 10)

  defp skip_ws(<<c, rest::binary>>) when c in [?\s, ?\t, ?\n, ?\r], do: skip_ws(rest)
  defp skip_ws(bin), do: bin

  defp parse_value(<<"{", rest::binary>>), do: parse_object_start(skip_ws(rest))
  defp parse_value(<<"[", rest::binary>>), do: parse_array_start(skip_ws(rest))
  defp parse_value(<<"\"", rest::binary>>), do: parse_string(rest, <<>>)
  defp parse_value(<<"true", rest::binary>>), do: {:ok, true, rest}
  defp parse_value(<<"false", rest::binary>>), do: {:ok, false, rest}
  defp parse_value(<<"null", rest::binary>>), do: {:ok, nil, rest}

  defp parse_value(<<c, _::binary>> = bin) when c == ?- or (c >= ?0 and c <= ?9) do
    parse_number(bin)
  end

  defp parse_value(other), do: {:error, {:unexpected_token, other}}

  defp parse_object_start(<<"}", rest::binary>>), do: {:ok, %{}, rest}
  defp parse_object_start(bin), do: parse_object_pairs(bin, %{})

  defp parse_object_pairs(<<"\"", rest::binary>>, acc) do
    with {:ok, key, rest1} <- parse_string(rest, <<>>),
         <<":", rest2::binary>> <- skip_ws(rest1),
         {:ok, val, rest3} <- parse_value(skip_ws(rest2)) do
      acc1 = :maps.put(key, val, acc)

      case skip_ws(rest3) do
        <<",", rest4::binary>> -> parse_object_pairs(skip_ws(rest4), acc1)
        <<"}", rest4::binary>> -> {:ok, acc1, rest4}
        other -> {:error, {:expected_comma_or_brace, other}}
      end
    else
      {:error, _} = err -> err
      other -> {:error, {:expected_colon, other}}
    end
  end

  defp parse_object_pairs(other, _acc), do: {:error, {:expected_object_key, other}}

  defp parse_array_start(<<"]", rest::binary>>), do: {:ok, [], rest}
  defp parse_array_start(bin), do: parse_array_elems(bin, [])

  defp parse_array_elems(bin, acc) do
    case parse_value(bin) do
      {:ok, val, rest} ->
        acc1 = [val | acc]

        case skip_ws(rest) do
          <<",", rest1::binary>> -> parse_array_elems(skip_ws(rest1), acc1)
          <<"]", rest1::binary>> -> {:ok, :lists.reverse(acc1), rest1}
          other -> {:error, {:expected_comma_or_bracket, other}}
        end

      {:error, _} = err ->
        err
    end
  end

  defp parse_string(<<"\"", rest::binary>>, acc), do: {:ok, acc, rest}
  defp parse_string(<<"\\\"", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\"">>)
  defp parse_string(<<"\\\\", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\\">>)
  defp parse_string(<<"\\/", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "/">>)
  defp parse_string(<<"\\b", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\b">>)
  defp parse_string(<<"\\f", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\f">>)
  defp parse_string(<<"\\n", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\n">>)
  defp parse_string(<<"\\r", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\r">>)
  defp parse_string(<<"\\t", rest::binary>>, acc), do: parse_string(rest, <<acc::binary, "\t">>)

  defp parse_string(<<"\\u", a, b, c, d, rest::binary>>, acc) do
    case parse_hex4(a, b, c, d) do
      {:ok, cp} when cp >= 0xD800 and cp <= 0xDBFF ->
        case rest do
          <<"\\u", e, f, g, h, rest2::binary>> ->
            case parse_hex4(e, f, g, h) do
              {:ok, low} when low >= 0xDC00 and low <= 0xDFFF ->
                full = 0x10000 + ((cp - 0xD800) <<< 10) + (low - 0xDC00)
                parse_string(rest2, <<acc::binary, full::utf8>>)

              _ ->
                {:error, :invalid_surrogate_pair}
            end

          _ ->
            {:error, :unpaired_surrogate}
        end

      {:ok, cp} ->
        parse_string(rest, <<acc::binary, cp::utf8>>)

      :error ->
        {:error, :invalid_unicode_escape}
    end
  end

  defp parse_string(<<c, rest::binary>>, acc) when c >= 32 do
    parse_string(rest, <<acc::binary, c>>)
  end

  defp parse_string(other, _acc), do: {:error, {:invalid_string, other}}

  defp parse_hex4(a, b, c, d) do
    case {hex_val(a), hex_val(b), hex_val(c), hex_val(d)} do
      {{:ok, v1}, {:ok, v2}, {:ok, v3}, {:ok, v4}} ->
        {:ok, (v1 <<< 12) ||| (v2 <<< 8) ||| (v3 <<< 4) ||| v4}

      _ ->
        :error
    end
  end

  defp hex_val(c) when c >= ?0 and c <= ?9, do: {:ok, c - ?0}
  defp hex_val(c) when c >= ?a and c <= ?f, do: {:ok, c - ?a + 10}
  defp hex_val(c) when c >= ?A and c <= ?F, do: {:ok, c - ?A + 10}
  defp hex_val(_), do: :error

  defp parse_number(bin) do
    {num_bin, is_float, rest} = scan_number(bin, <<>>, false)

    try do
      val =
        if is_float do
          :erlang.binary_to_float(ensure_float_dot(num_bin))
        else
          :erlang.binary_to_integer(num_bin)
        end

      {:ok, val, rest}
    catch
      _, _ -> {:error, {:invalid_number, num_bin}}
    end
  end

  defp scan_number(<<c, rest::binary>>, acc, is_float)
       when (c >= ?0 and c <= ?9) or c == ?- or c == ?+ do
    scan_number(rest, <<acc::binary, c>>, is_float)
  end

  defp scan_number(<<c, rest::binary>>, acc, _is_float) when c in [?., ?e, ?E] do
    scan_number(rest, <<acc::binary, c>>, true)
  end

  defp scan_number(rest, acc, is_float), do: {acc, is_float, rest}

  defp ensure_float_dot(bin) do
    case :binary.match(bin, ".") do
      {_, _} ->
        bin

      :nomatch ->
        case :binary.match(bin, ["e", "E"]) do
          {pos, 1} ->
            <<pre::binary-size(^pos), post::binary>> = bin
            <<pre::binary, ".0", post::binary>>

          :nomatch ->
            <<bin::binary, ".0">>
        end
    end
  end
end

defmodule Spock.Dst.Rng do
  @moduledoc """
  Deterministic PRNG for BEAM DST simulations.

  - On AtomVM WASI (`spock-dst-wasm`), `from_env/0` wraps the WASI seeded RNG
    (`:atomvm.random/0` / `:atomvm.rand_bytes/1`), which is seeded deterministically
    by the host from `SPOCK_SEED`.
  - On standard Elixir/OTP (or whenever `from_seed/1` is called explicitly on either
    runtime), uses SplitMix64 matching Rust `spock_trace::dst::Rng` bit-for-bit.
  """

  @compile {:no_warn_undefined, [:atomvm]}

  import Bitwise

  @mask64 0xFFFFFFFFFFFFFFFF
  @golden64 0x9E3779B97F4A7C15
  @mix1 0xBF58476D1CE4E5B9
  @mix2 0x94D049BB133111EB

  defstruct [:mode, :state]

  @type t :: %__MODULE__{mode: :splitmix64 | :atomvm, state: non_neg_integer() | nil}

  @doc "Create an RNG from the runtime environment (`:atomvm` on AtomVM WASI, SplitMix64 from `SPOCK_SEED` on OTP)."
  @spec from_env() :: t()
  def from_env do
    if Spock.Dst.atomvm?() do
      from_atomvm()
    else
      from_seed(Spock.Dst.env_seed())
    end
  end

  @doc "Create a deterministic SplitMix64 RNG from an explicit integer seed (identical on AtomVM and OTP)."
  @spec from_seed(integer()) :: t()
  def from_seed(seed) when is_integer(seed) do
    %__MODULE__{mode: :splitmix64, state: bxor(seed, @golden64) &&& @mask64}
  end

  @doc "Create an RNG backed by AtomVM WASI seeded entropy (`:atomvm.random/0` / `:atomvm.rand_bytes/1`)."
  @spec from_atomvm() :: t()
  def from_atomvm do
    %__MODULE__{mode: :atomvm, state: nil}
  end

  @doc "Generate the next unsigned 64-bit integer and updated RNG."
  @spec next_u64(t()) :: {non_neg_integer(), t()}
  def next_u64(%__MODULE__{mode: :splitmix64, state: state} = rng) do
    next_state = (state + @golden64) &&& @mask64
    z1 = (bxor(next_state, next_state >>> 30) * @mix1) &&& @mask64
    z2 = (bxor(z1, z1 >>> 27) * @mix2) &&& @mask64
    out = bxor(z2, z2 >>> 31) &&& @mask64
    {out, %{rng | state: next_state}}
  end

  def next_u64(%__MODULE__{mode: :atomvm} = rng) do
    val =
      try do
        <<n::unsigned-little-integer-size(64)>> = :atomvm.rand_bytes(8)
        n
      catch
        _, _ ->
          a = :atomvm.random() &&& 0x7FFFFFFF
          b = :atomvm.random() &&& 0x7FFFFFFF
          c = :atomvm.random() &&& 0x3
          ((a <<< 33) ||| (b <<< 2) ||| c) &&& @mask64
      end

    {val, rng}
  end

  @doc "Generate the next unsigned 32-bit integer and updated RNG."
  @spec next_u32(t()) :: {non_neg_integer(), t()}
  def next_u32(%__MODULE__{mode: :atomvm} = rng) do
    val =
      try do
        <<n::unsigned-little-integer-size(32)>> = :atomvm.rand_bytes(4)
        n
      catch
        _, _ -> :atomvm.random() &&& 0x7FFFFFFF
      end

    {val, rng}
  end

  def next_u32(%__MODULE__{} = rng) do
    {u64, rng1} = next_u64(rng)
    {u64 >>> 32, rng1}
  end

  @doc "Generate a uniform integer in `0..(bound - 1)` (returns `0` if `bound <= 0`)."
  @spec int(t(), integer()) :: {non_neg_integer(), t()}
  def int(%__MODULE__{} = rng, bound) when bound <= 0, do: {0, rng}

  def int(%__MODULE__{mode: :atomvm} = rng, bound) when bound <= 0x7FFFFFFF do
    {rem(:atomvm.random(), bound), rng}
  end

  def int(%__MODULE__{} = rng, bound) do
    {val, rng1} = next_u64(rng)
    {rem(val, bound), rng1}
  end

  @doc "Generate a uniform integer in `min..max` inclusive."
  @spec range(t(), integer(), integer()) :: {integer(), t()}
  def range(%__MODULE__{} = rng, min, max) when max <= min, do: {min, rng}

  def range(%__MODULE__{} = rng, min, max) do
    {offset, rng1} = int(rng, max - min + 1)
    {min + offset, rng1}
  end

  @doc "Return `true` with probability `pct / 100`."
  @spec chance_pct(t(), integer()) :: {boolean(), t()}
  def chance_pct(%__MODULE__{} = rng, pct) when pct <= 0, do: {false, rng}
  def chance_pct(%__MODULE__{} = rng, pct) when pct >= 100, do: {true, rng}

  def chance_pct(%__MODULE__{} = rng, pct) do
    {v, rng1} = int(rng, 100)
    {v < pct, rng1}
  end

  @doc "Pick a random element from a list (`nil` if empty)."
  @spec choose(t(), [a]) :: {a | nil, t()} when a: var
  def choose(%__MODULE__{} = rng, []), do: {nil, rng}

  def choose(%__MODULE__{} = rng, list) when is_list(list) do
    len = length(list)
    {idx, rng1} = int(rng, len)
    {:lists.nth(idx + 1, list), rng1}
  end

  @doc "Deterministic Fisher-Yates shuffle."
  @spec shuffle(t(), [a]) :: {[a], t()} when a: var
  def shuffle(%__MODULE__{} = rng, []), do: {[], rng}
  def shuffle(%__MODULE__{} = rng, [single]), do: {[single], rng}

  def shuffle(%__MODULE__{} = rng, list) when is_list(list) do
    tuple = :erlang.list_to_tuple(list)
    len = tuple_size(tuple)
    {shuffled, rng1} = fisher_yates(len, tuple, rng)
    {:erlang.tuple_to_list(shuffled), rng1}
  end

  defp fisher_yates(1, tuple, rng), do: {tuple, rng}

  defp fisher_yates(i, tuple, rng) do
    {j0, rng1} = int(rng, i)
    j = j0 + 1
    vi = :erlang.element(i, tuple)
    vj = :erlang.element(j, tuple)
    tuple1 = :erlang.setelement(i, :erlang.setelement(j, tuple, vi), vj)
    fisher_yates(i - 1, tuple1, rng1)
  end
end

defmodule Spock.Dst.Emitter do
  @moduledoc """
  Zero-dependency JSONL trace emitter for `spock test` (`mode = dst`).

  Works cleanly on both AtomVM WASI (no `Jason` or `Poison` required) and
  standard Elixir/OTP. Object keys are emitted in sorted order for bit-for-bit
  deterministic traces.

  ## Examples

      alias Spock.Dst.Emitter

      # Direct stdout emission (most common inside spock-dst-wasm)
      Emitter.init(%{holder: -1, epoch: 0, held: false})
      Emitter.step("BeamLease::acquire", [0], %{holder: 0, epoch: 1, held: true})
      Emitter.step("BeamLease::advance_time", %{holder: -1, epoch: 1, held: false})

      # Custom sink (e.g. unit testing or buffered capture)
      em = Emitter.new(fn line -> send(self(), {:trace, line}) end)
      Emitter.init(em, %{ok: true})
      Emitter.step(em, "MyModel::tick", [1], %{ok: true})
  """

  defstruct sink: :stdout

  @type sink :: :stdout | pid() | (binary() -> term())
  @type t :: %__MODULE__{sink: sink()}

  @doc "Return an emitter handle writing JSONL lines to stdout."
  @spec stdout() :: t()
  def stdout, do: %__MODULE__{sink: :stdout}

  @doc "Create an emitter writing each JSONL line (without trailing newline to functions, with newline to IO devices)."
  @spec new(sink()) :: t()
  def new(sink) when sink == :stdout or is_pid(sink) or is_function(sink, 1) do
    %__MODULE__{sink: sink}
  end

  @doc "Encode an initial state line (`{\"state\":...}`)."
  @spec encode_init(map()) :: binary()
  def encode_init(state) when is_map(state) do
    :erlang.iolist_to_binary(["{\"state\":", Spock.Dst.encode_json_iodata(state), "}"])
  end

  @doc "Encode an action step line (`{\"action\":...,\"args\":[...],\"state\":...}`)."
  @spec encode_step(binary() | atom() | charlist(), [term()], map()) :: binary()
  def encode_step(action, args \\ [], state) when is_list(args) and is_map(state) do
    action_bin = to_action_bin(action)

    :erlang.iolist_to_binary([
      "{\"action\":",
      Spock.Dst.encode_json_string(action_bin),
      ",\"args\":",
      Spock.Dst.encode_json_iodata(args),
      ",\"state\":",
      Spock.Dst.encode_json_iodata(state),
      "}"
    ])
  end

  @doc "Emit the initial state observation to stdout."
  @spec init(map()) :: :ok
  def init(state) when is_map(state) do
    init(stdout(), state)
  end

  @doc "Emit the initial state observation using an explicit emitter."
  @spec init(t(), map()) :: :ok
  def init(%__MODULE__{} = emitter, state) when is_map(state) do
    write_line(emitter, encode_init(state))
  end

  @doc "Emit a zero-argument action step to stdout."
  @spec step(binary() | atom() | charlist(), map()) :: :ok
  def step(action, state) when is_map(state) do
    step(stdout(), action, [], state)
  end

  @doc """
  Emit an action step:

  - `step(action, args, state)` writes to stdout with explicit `args` list.
  - `step(%Emitter{} = em, action, state)` writes a zero-argument step to `em`.
  """
  @spec step(t(), binary() | atom() | charlist(), map()) :: :ok
  @spec step(binary() | atom() | charlist(), [term()], map()) :: :ok
  def step(%__MODULE__{} = emitter, action, state) when is_map(state) do
    step(emitter, action, [], state)
  end

  def step(action, args, state) when is_list(args) and is_map(state) do
    step(stdout(), action, args, state)
  end

  @doc "Emit an action step with explicit emitter and positional args."
  @spec step(t(), binary() | atom() | charlist(), [term()], map()) :: :ok
  def step(%__MODULE__{} = emitter, action, args, state) when is_list(args) and is_map(state) do
    write_line(emitter, encode_step(action, args, state))
  end

  defp write_line(%__MODULE__{sink: :stdout}, line_bin) do
    :io.put_chars([line_bin, "\n"])
    :ok
  end

  defp write_line(%__MODULE__{sink: fun}, line_bin) when is_function(fun, 1) do
    _ = fun.(line_bin)
    :ok
  end

  defp write_line(%__MODULE__{sink: device}, line_bin) when is_pid(device) do
    :io.put_chars(device, [line_bin, "\n"])
    :ok
  end

  defp to_action_bin(a) when is_binary(a), do: a
  defp to_action_bin(a) when is_atom(a), do: :erlang.atom_to_binary(a, :utf8)
  defp to_action_bin(a) when is_list(a), do: :erlang.list_to_binary(a)
end

defmodule Spock.Dst.Ctl do
  @moduledoc """
  Client for the deterministic sandbox host control plane (`/dev/spock_ctl`).

  Uses `:atomvm.posix_open/2` + `posix_write/2` + `posix_read/2` + `posix_close/1`
  inside AtomVM WASI, and `:file.open/2` on standard OTP. Pass `from_transport/2,3`
  for in-memory unit testing.
  """

  @compile {:no_warn_undefined, [:atomvm]}

  defstruct [:backend, :handle]

  @type intensity :: :low | :medium | :high | binary()
  @type t :: %__MODULE__{backend: :atomvm | :otp | :custom, handle: term()}

  @doc "Open `/dev/spock_ctl` (or a custom path). Fails with `{:error, :enoent}` outside `spock-dst-wasm`."
  @spec connect(binary() | charlist()) :: {:ok, t()} | {:error, term()}
  def connect(path \\ Spock.Dst.ctl_path()) do
    path_bin = to_path_bin(path)

    if Spock.Dst.atomvm?() do
      case :atomvm.posix_open(path_bin, [:o_rdwr]) do
        {:ok, fd} -> {:ok, %__MODULE__{backend: :atomvm, handle: fd}}
        {:error, reason} -> {:error, reason}
      end
    else
      case :file.open(path_bin, [:read, :write, :binary, :raw]) do
        {:ok, fd} -> {:ok, %__MODULE__{backend: :otp, handle: fd}}
        {:error, reason} -> {:error, reason}
      end
    end
  end

  @doc "Open `/dev/spock_ctl`, raising `RuntimeError` on failure."
  @spec connect!(binary() | charlist()) :: t()
  def connect!(path \\ Spock.Dst.ctl_path()) do
    case connect(path) do
      {:ok, ctl} -> ctl
      {:error, reason} -> raise RuntimeError, "failed to open spock_ctl: #{inspect(reason)}"
    end
  end

  @doc "Open `/dev/spock_ctl` if inside `spock-dst-wasm`, returning `nil` otherwise."
  @spec try_connect(binary() | charlist()) :: t() | nil
  def try_connect(path \\ Spock.Dst.ctl_path()) do
    case connect(path) do
      {:ok, ctl} -> ctl
      {:error, _} -> nil
    end
  end

  @doc "Build a `Ctl` client backed by custom write/read/close callbacks (useful for unit tests)."
  @spec from_transport(
          (binary() -> :ok | {:error, term()}),
          (() -> {:ok, binary()} | :eof | {:error, term()}),
          (() -> :ok | {:error, term()})
        ) :: t()
  def from_transport(write_fn, read_fn, close_fn \\ fn -> :ok end)
      when is_function(write_fn, 1) and is_function(read_fn, 0) and is_function(close_fn, 0) do
    %__MODULE__{backend: :custom, handle: {write_fn, read_fn, close_fn}}
  end

  @doc "Close the control-plane handle."
  @spec close(t()) :: :ok | {:error, term()}
  def close(%__MODULE__{backend: :atomvm, handle: fd}), do: :atomvm.posix_close(fd)
  def close(%__MODULE__{backend: :otp, handle: fd}), do: :file.close(fd)
  def close(%__MODULE__{backend: :custom, handle: {_w, _r, close_fn}}), do: close_fn.()

  @doc "Send a raw JSON request map to `/dev/spock_ctl` and parse the JSON reply."
  @spec call(t(), map()) :: {:ok, map()} | {:error, term()}
  def call(%__MODULE__{} = ctl, req) when is_map(req) do
    line = :erlang.iolist_to_binary([Spock.Dst.encode_json(req), "\n"])

    with :ok <- write_all(ctl, line),
         {:ok, resp_line} <- read_line(ctl, <<>>),
         {:ok, resp} <- decode_reply(resp_line) do
      case resp do
        %{"ok" => true} -> {:ok, resp}
        %{} -> {:error, :maps.get("error", resp, "spock_ctl request failed")}
        other -> {:error, {:invalid_response, other}}
      end
    end
  end

  @doc "Ping the host control plane."
  @spec ping(t()) :: {:ok, map()} | {:error, term()}
  def ping(ctl), do: call(ctl, %{"op" => "ping"})

  # -- VFS Fault Injection & Telemetry --

  @doc "Discard all unsynced dirty VFS writes, reverting every file to its last `fsync` state."
  @spec vfs_power_loss(t()) :: {:ok, non_neg_integer()} | {:error, term()}
  def vfs_power_loss(ctl) do
    with {:ok, r} <- call(ctl, %{"op" => "vfs.power_loss"}) do
      {:ok, :maps.get("power_losses", r, 0)}
    end
  end

  @doc "Inject `EIO` after `countdown` subsequent VFS writes (`0` = next write fails)."
  @spec vfs_inject_write_err(t(), non_neg_integer()) :: :ok | {:error, term()}
  def vfs_inject_write_err(ctl, countdown \\ 0) do
    with {:ok, _} <- call(ctl, %{"op" => "vfs.inject_write_err", "count" => countdown}), do: :ok
  end

  @doc "Tear the next VFS write after writing at most `max_bytes`, then return `EIO`."
  @spec vfs_inject_torn_write(t(), non_neg_integer()) :: :ok | {:error, term()}
  def vfs_inject_torn_write(ctl, max_bytes) do
    with {:ok, _} <- call(ctl, %{"op" => "vfs.inject_torn_write", "max_bytes" => max_bytes}),
         do: :ok
  end

  @doc "Set or clear (`nil`) a virtual disk quota in bytes (`ENOSPC` when exceeded)."
  @spec vfs_set_max_bytes(t(), non_neg_integer() | nil) :: :ok | {:error, term()}
  def vfs_set_max_bytes(ctl, bytes) do
    with {:ok, _} <- call(ctl, %{"op" => "vfs.set_max_bytes", "bytes" => bytes}), do: :ok
  end

  @doc "Flip bits in a VFS file (`dirty` and `durable`) to simulate silent on-disk bit-rot."
  @spec vfs_corrupt_file(t(), binary() | charlist(), non_neg_integer(), non_neg_integer()) ::
          {:ok, boolean()} | {:error, term()}
  def vfs_corrupt_file(ctl, path, offset, xor_mask \\ 0xFF) do
    req = %{
      "op" => "vfs.corrupt_file",
      "path" => to_path_bin(path),
      "offset" => offset,
      "xor_mask" => xor_mask
    }

    with {:ok, r} <- call(ctl, req) do
      {:ok, :maps.get("changed", r, false)}
    end
  end

  @doc "Read virtual filesystem telemetry counters."
  @spec vfs_stats(t()) :: {:ok, map()} | {:error, term()}
  def vfs_stats(ctl) do
    with {:ok, r} <- call(ctl, %{"op" => "vfs.stats"}) do
      {:ok,
       %{
         writes: :maps.get("writes", r, 0),
         reads: :maps.get("reads", r, 0),
         syncs: :maps.get("syncs", r, 0),
         ioerrs: :maps.get("ioerrs", r, 0),
         enospc: :maps.get("enospc", r, 0),
         torn_writes: :maps.get("torn_writes", r, 0),
         power_losses: :maps.get("power_losses", r, 0),
         corrupts: :maps.get("corrupts", r, 0),
         total_bytes: :maps.get("total_bytes", r, 0),
         dirty_files: :maps.get("dirty_files", r, 0)
       }}
    end
  end

  # -- Virtual Clock Control --

  @doc "Query current virtual wall and monotonic clocks."
  @spec time_now(t()) :: {:ok, map()} | {:error, term()}
  def time_now(ctl) do
    with {:ok, r} <- call(ctl, %{"op" => "time.now"}) do
      {:ok,
       %{
         wall_ns: :maps.get("wall_ns", r, 0),
         wall_ms: :maps.get("wall_ms", r, 0),
         mono_ns: :maps.get("mono_ns", r, 0),
         mono_ms: :maps.get("mono_ms", r, 0),
         warped_ms: :maps.get("warped_ms", r, 0)
       }}
    end
  end

  @doc "Instantly advance both monotonic and wall virtual clocks by `ms` milliseconds."
  @spec time_advance_ms(t(), non_neg_integer()) :: {:ok, non_neg_integer()} | {:error, term()}
  def time_advance_ms(ctl, ms) do
    with {:ok, r} <- call(ctl, %{"op" => "time.advance_ms", "ms" => ms}) do
      {:ok, :maps.get("wall_ms", r, 0)}
    end
  end

  @doc "Jump ONLY the wall clock forward or backward by `delta_ms` (NTP skew / leap second)."
  @spec time_jump_wall_ms(t(), integer()) :: {:ok, non_neg_integer()} | {:error, term()}
  def time_jump_wall_ms(ctl, delta_ms) do
    with {:ok, r} <- call(ctl, %{"op" => "time.jump_wall_ms", "delta_ms" => delta_ms}) do
      {:ok, :maps.get("wall_ms", r, 0)}
    end
  end

  # -- Virtual Network Control --

  @doc "Isolate or reconnect a virtual network node."
  @spec net_partition_node(t(), non_neg_integer(), boolean()) :: :ok | {:error, term()}
  def net_partition_node(ctl, node, isolated \\ true) do
    with {:ok, _} <- call(ctl, %{"op" => "net.partition", "node" => node, "isolated" => isolated}),
         do: :ok
  end

  @doc "Block or unblock a link between two virtual network nodes."
  @spec net_partition_link(t(), non_neg_integer(), non_neg_integer(), boolean(), boolean()) ::
          :ok | {:error, term()}
  def net_partition_link(ctl, from, to, blocked \\ true, asymmetric \\ false) do
    req = %{
      "op" => "net.partition",
      "from" => from,
      "to" => to,
      "blocked" => blocked,
      "asymmetric" => asymmetric
    }

    with {:ok, _} <- call(ctl, req), do: :ok
  end

  @doc "Heal all virtual network partitions and blocked links."
  @spec net_heal(t()) :: :ok | {:error, term()}
  def net_heal(ctl) do
    with {:ok, _} <- call(ctl, %{"op" => "net.heal"}), do: :ok
  end

  @doc "Configure virtual network packet fault percentages (`drop_pct`, `reorder_pct`, `duplicate_pct`)."
  @spec net_set_faults(t(), non_neg_integer(), non_neg_integer(), non_neg_integer()) ::
          :ok | {:error, term()}
  def net_set_faults(ctl, drop_pct, reorder_pct, duplicate_pct) do
    req = %{
      "op" => "net.set_faults",
      "drop_pct" => drop_pct,
      "reorder_pct" => reorder_pct,
      "duplicate_pct" => duplicate_pct
    }

    with {:ok, _} <- call(ctl, req), do: :ok
  end

  @doc "Read virtual network telemetry counters."
  @spec net_stats(t()) :: {:ok, map()} | {:error, term()}
  def net_stats(ctl) do
    with {:ok, r} <- call(ctl, %{"op" => "net.stats"}) do
      {:ok,
       %{
         sent: :maps.get("sent", r, 0),
         dropped: :maps.get("dropped", r, 0),
         duplicated: :maps.get("duplicated", r, 0),
         delivered: :maps.get("delivered", r, 0)
       }}
    end
  end

  # -- Ambient Chaos & Faults --

  @doc "Enable ambient seeded chaos across domains (e.g. `[:vfs, :net]` or `[\"vfs\"]`)."
  @spec faults_chaos(t(), intensity(), [atom() | binary()]) :: {:ok, map()} | {:error, term()}
  def faults_chaos(ctl, intensity \\ :medium, domains \\ ["vfs", "net"]) do
    req = %{
      "op" => "faults.chaos",
      "intensity" => to_str_bin(intensity),
      "domains" => for(d <- domains, do: to_str_bin(d))
    }

    call(ctl, req)
  end

  @doc "Clear all injected VFS/Net faults, quotas, and partitions."
  @spec faults_clear(t()) :: :ok | {:error, term()}
  def faults_clear(ctl) do
    with {:ok, _} <- call(ctl, %{"op" => "faults.clear"}), do: :ok
  end

  # -- Host Event Tracing --

  @doc "Enable host-side control-plane event tracing on the given channels."
  @spec trace_enable(t(), [atom() | binary()]) :: :ok | {:error, term()}
  def trace_enable(ctl, channels \\ ["*"]) do
    req = %{
      "op" => "trace.enable",
      "channels" => for(c <- channels, do: to_str_bin(c))
    }

    with {:ok, _} <- call(ctl, req), do: :ok
  end

  @doc "Disable host-side control-plane event tracing."
  @spec trace_disable(t()) :: :ok | {:error, term()}
  def trace_disable(ctl) do
    with {:ok, _} <- call(ctl, %{"op" => "trace.disable"}), do: :ok
  end

  @doc "Read recorded host-side trace events, optionally filtered to a single channel."
  @spec trace_read(t(), atom() | binary() | nil) :: {:ok, [map()]} | {:error, term()}
  def trace_read(ctl, channel \\ nil) do
    ch = if channel == nil, do: nil, else: to_str_bin(channel)

    with {:ok, r} <- call(ctl, %{"op" => "trace.read", "channel" => ch}) do
      {:ok, :maps.get("events", r, [])}
    end
  end

  # -- Host Snapshots --

  @doc "Save a named host-side snapshot of VFS + virtual clocks mid-run."
  @spec snapshot_save(t(), binary() | atom()) :: :ok | {:error, term()}
  def snapshot_save(ctl, name) do
    with {:ok, _} <- call(ctl, %{"op" => "snapshot.save", "name" => to_str_bin(name)}), do: :ok
  end

  @doc "Restore a previously saved host-side snapshot mid-run."
  @spec snapshot_restore(t(), binary() | atom()) :: :ok | {:error, term()}
  def snapshot_restore(ctl, name) do
    with {:ok, _} <- call(ctl, %{"op" => "snapshot.restore", "name" => to_str_bin(name)}), do: :ok
  end

  # -- Private I/O helpers --

  defp write_all(%__MODULE__{backend: :atomvm, handle: fd}, bin), do: atomvm_write_loop(fd, bin)
  defp write_all(%__MODULE__{backend: :otp, handle: fd}, bin), do: :file.write(fd, bin)
  defp write_all(%__MODULE__{backend: :custom, handle: {w, _r, _c}}, bin), do: w.(bin)

  defp atomvm_write_loop(_fd, <<>>), do: :ok

  defp atomvm_write_loop(fd, bin) do
    case :atomvm.posix_write(fd, bin) do
      {:ok, n} when n >= byte_size(bin) ->
        :ok

      {:ok, n} when n > 0 ->
        <<_::binary-size(^n), rest::binary>> = bin
        atomvm_write_loop(fd, rest)

      {:ok, 0} ->
        {:error, :short_write}

      {:error, reason} ->
        {:error, reason}
    end
  end

  defp read_line(ctl, acc) do
    case read_chunk(ctl) do
      {:ok, chunk} ->
        combined = <<acc::binary, chunk::binary>>

        case split_newline(combined) do
          {:line, line} -> {:ok, line}
          :more -> read_line(ctl, combined)
        end

      :eof ->
        if acc == <<>>, do: {:error, :eof}, else: {:ok, acc}

      {:error, reason} ->
        {:error, reason}
    end
  end

  defp read_chunk(%__MODULE__{backend: :atomvm, handle: fd}), do: :atomvm.posix_read(fd, 4096)
  defp read_chunk(%__MODULE__{backend: :otp, handle: fd}), do: :file.read(fd, 4096)
  defp read_chunk(%__MODULE__{backend: :custom, handle: {_w, r, _c}}), do: r.()

  defp split_newline(bin) do
    case :binary.match(bin, "\n") do
      {pos, 1} ->
        <<line::binary-size(^pos), _::binary>> = bin
        {:line, line}

      :nomatch ->
        :more
    end
  end

  defp decode_reply(line) do
    case Spock.Dst.decode_json(line) do
      {:ok, val} -> {:ok, val}
      {:error, reason} -> {:error, {:invalid_json, reason}}
    end
  end

  defp to_path_bin(p) when is_binary(p), do: p
  defp to_path_bin(p) when is_list(p), do: :erlang.list_to_binary(p)

  defp to_str_bin(v) when is_binary(v), do: v
  defp to_str_bin(v) when is_atom(v), do: :erlang.atom_to_binary(v, :utf8)
  defp to_str_bin(v) when is_list(v), do: :erlang.list_to_binary(v)
end

defmodule Spock.Dst.Spy do
  @moduledoc """
  Process-based programmable spy for BEAM DST harnesses.

  Uses raw `spawn`/`send`/`receive` so it works identically on both AtomVM WASI
  and standard Elixir/OTP. Records every invocation argument and lets tests
  queue deterministic overrides (`:call_through`, `{:return, val}`, or
  `{:apply, fun}`).

  ## Example

      {:ok, spy} = Spock.Dst.Spy.start_link()
      Spock.Dst.Spy.return(spy, {:error, :timeout})
      {:error, :timeout} = Spock.Dst.Spy.invoke(spy, :acquire, fn _ -> :ok end)
      :ok = Spock.Dst.Spy.invoke(spy, :acquire, fn _ -> :ok end)
      [:acquire, :acquire] = Spock.Dst.Spy.calls(spy)
      Spock.Dst.Spy.stop(spy)
  """

  @type action :: :call_through | {:return, term()} | {:apply, (term() -> term())}

  @doc "Start an unlinked spy process."
  @spec start() :: {:ok, pid()}
  def start do
    {:ok, spawn(fn -> loop([], []) end)}
  end

  @doc "Start a linked spy process."
  @spec start_link() :: {:ok, pid()}
  def start_link do
    {:ok, spawn_link(fn -> loop([], []) end)}
  end

  @doc "Stop the spy process."
  @spec stop(pid()) :: :ok
  def stop(spy) when is_pid(spy) do
    ref = make_ref()
    send(spy, {:stop, self(), ref})
    receive do
      {^ref, :ok} -> :ok
    end
  end

  @doc "Queue a behavior (`:call_through`, `{:return, value}`, or `{:apply, fun}`) in FIFO order."
  @spec push(pid(), action()) :: :ok
  def push(spy, action) when is_pid(spy) do
    rpc(spy, {:push, action})
  end

  @doc "Shorthand for `push(spy, {:return, value})`."
  @spec return(pid(), term()) :: :ok
  def return(spy, value) when is_pid(spy), do: push(spy, {:return, value})

  @doc "Shorthand for `push(spy, :call_through)`."
  @spec call_through(pid()) :: :ok
  def call_through(spy) when is_pid(spy), do: push(spy, :call_through)

  @doc "Clear all queued behaviors while preserving recorded call history."
  @spec clear_behaviors(pid()) :: :ok
  def clear_behaviors(spy) when is_pid(spy), do: rpc(spy, :clear_behaviors)

  @doc "Invoke `real_fun.(arg)` unless a queued override intercepts it; records `arg`."
  @spec invoke(pid(), arg, (arg -> res)) :: res when arg: var, res: var
  def invoke(spy, arg, real_fun) when is_pid(spy) and is_function(real_fun, 1) do
    case rpc(spy, {:pop_and_record, arg}) do
      {:return, val} -> val
      {:apply, fun} -> fun.(arg)
      :call_through -> real_fun.(arg)
    end
  end

  @doc "Return all recorded invocation arguments in chronological order."
  @spec calls(pid()) :: [term()]
  def calls(spy) when is_pid(spy), do: rpc(spy, :calls)

  @doc "Return total number of recorded invocations."
  @spec call_count(pid()) :: non_neg_integer()
  def call_count(spy) when is_pid(spy), do: rpc(spy, :call_count)

  @doc "Clear both recorded calls and queued behaviors."
  @spec reset(pid()) :: :ok
  def reset(spy) when is_pid(spy), do: rpc(spy, :reset)

  defp rpc(spy, msg) do
    ref = make_ref()
    send(spy, {:rpc, self(), ref, msg})
    receive do
      {^ref, reply} -> reply
    end
  end

  defp loop(calls_rev, queue) do
    receive do
      {:rpc, from, ref, {:push, action}} ->
        send(from, {ref, :ok})
        loop(calls_rev, queue ++ [action])

      {:rpc, from, ref, :clear_behaviors} ->
        send(from, {ref, :ok})
        loop(calls_rev, [])

      {:rpc, from, ref, {:pop_and_record, arg}} ->
        {action, rest} =
          case queue do
            [h | t] -> {h, t}
            [] -> {:call_through, []}
          end

        send(from, {ref, action})
        loop([arg | calls_rev], rest)

      {:rpc, from, ref, :calls} ->
        send(from, {ref, :lists.reverse(calls_rev)})
        loop(calls_rev, queue)

      {:rpc, from, ref, :call_count} ->
        send(from, {ref, length(calls_rev)})
        loop(calls_rev, queue)

      {:rpc, from, ref, :reset} ->
        send(from, {ref, :ok})
        loop([], [])

      {:stop, from, ref} ->
        send(from, {ref, :ok})
        :ok
    end
  end
end

defmodule Spock.Dst.Barrier do
  @moduledoc """
  Process-based deterministic cyclic race barrier for BEAM processes.

  Holds `parties` concurrent processes at a rendezvous point and releases them
  all in a deterministic order once every party arrives — forcing reproducible
  concurrency races without non-deterministic OS sleeps. Works on both AtomVM
  WASI and standard Elixir/OTP.

  ## Release orders (`order:` option)

  - `:fifo` (default) — release in arrival order.
  - `:reverse` — release in reverse arrival order.
  - `:sort_by_id` — release sorted ascending by `party_id`.
  - `{:seed, integer}` — deterministic SplitMix64 shuffle per round (`seed + round`).
  - `[party_id, ...]` — explicit priority order for known party IDs.
  """

  @type order :: :fifo | :reverse | :sort_by_id | {:seed, integer()} | [term()]

  @doc "Start an unlinked cyclic race barrier for `parties` processes."
  @spec start(pos_integer(), keyword()) :: {:ok, pid()}
  def start(parties, opts \\ []) when is_integer(parties) and parties > 0 and is_list(opts) do
    order = get_opt(opts, :order, :fifo)
    {:ok, spawn(fn -> loop(parties, order, 0, []) end)}
  end

  @doc "Start a linked cyclic race barrier for `parties` processes."
  @spec start_link(pos_integer(), keyword()) :: {:ok, pid()}
  def start_link(parties, opts \\ []) when is_integer(parties) and parties > 0 and is_list(opts) do
    order = get_opt(opts, :order, :fifo)
    {:ok, spawn_link(fn -> loop(parties, order, 0, []) end)}
  end

  defp get_opt(opts, key, default) do
    case :lists.keyfind(key, 1, opts) do
      {^key, val} -> val
      false -> default
    end
  end

  @doc "Arrive at the barrier and block until all `parties` have arrived."
  @spec arrive(pid(), term(), timeout()) :: :ok | {:error, :timeout}
  def arrive(barrier, party_id \\ nil, timeout \\ :infinity) when is_pid(barrier) do
    id = if party_id == nil, do: self(), else: party_id
    ref = make_ref()
    send(barrier, {:arrive, self(), ref, id})

    receive do
      {:barrier_release, ^ref} -> :ok
    after
      timeout ->
        send(barrier, {:cancel, ref})
        {:error, :timeout}
    end
  end

  @doc "Inspect barrier state (`%{parties: n, waiting: w, rounds: r}`)."
  @spec stats(pid()) :: %{parties: pos_integer(), waiting: non_neg_integer(), rounds: non_neg_integer()}
  def stats(barrier) when is_pid(barrier) do
    ref = make_ref()
    send(barrier, {:stats, self(), ref})
    receive do
      {^ref, info} -> info
    end
  end

  @doc "Stop the barrier process."
  @spec stop(pid()) :: :ok
  def stop(barrier) when is_pid(barrier) do
    ref = make_ref()
    send(barrier, {:stop, self(), ref})
    receive do
      {^ref, :ok} -> :ok
    end
  end

  defp loop(parties, order, rounds, waiters) do
    receive do
      {:arrive, pid, ref, party_id} ->
        waiters1 = [{pid, ref, party_id} | waiters]

        if length(waiters1) >= parties do
          ordered = order_waiters(:lists.reverse(waiters1), order, rounds)

          :lists.foreach(
            fn {wpid, wref, _} -> send(wpid, {:barrier_release, wref}) end,
            ordered
          )

          loop(parties, order, rounds + 1, [])
        else
          loop(parties, order, rounds, waiters1)
        end

      {:cancel, ref} ->
        waiters1 = :lists.filter(fn {_, wref, _} -> wref != ref end, waiters)
        loop(parties, order, rounds, waiters1)

      {:stats, from, ref} ->
        send(from, {ref, %{parties: parties, waiting: length(waiters), rounds: rounds}})
        loop(parties, order, rounds, waiters)

      {:stop, from, ref} ->
        send(from, {ref, :ok})
        :ok
    end
  end

  defp order_waiters(fifo, :fifo, _round), do: fifo
  defp order_waiters(fifo, :reverse, _round), do: :lists.reverse(fifo)

  defp order_waiters(fifo, :sort_by_id, _round) do
    :lists.sort(fn {_, _, a}, {_, _, b} -> a <= b end, fifo)
  end

  defp order_waiters(fifo, {:seed, seed}, round) do
    rng = Spock.Dst.Rng.from_seed(seed + round)
    {shuffled, _} = Spock.Dst.Rng.shuffle(rng, fifo)
    shuffled
  end

  defp order_waiters(fifo, explicit_ids, _round) when is_list(explicit_ids) do
    index_map = index_list(explicit_ids, 0, %{})
    default_idx = length(explicit_ids)

    :lists.sort(
      fn {_, _, a}, {_, _, b} ->
        :maps.get(a, index_map, default_idx) <= :maps.get(b, index_map, default_idx)
      end,
      fifo
    )
  end

  defp order_waiters(fifo, _, _round), do: fifo

  defp index_list([], _idx, acc), do: acc
  defp index_list([h | t], idx, acc), do: index_list(t, idx + 1, :maps.put(h, idx, acc))
end
