defmodule Spock.ProtocolError do
  @moduledoc """
  Raised when the `spock` binary is missing, times out, or returns an invalid
  JSON/exit-code protocol response. Not a model verdict.
  """
  defexception [:message, :exit_code, :stderr]
end

defmodule Spock.ConformanceError do
  @moduledoc """
  Raised when `spock trace` returns a valid non-matching verdict (divergence,
  invariant violation, step property violation, coverage gate failure, or spec error).
  """
  defexception [:message, :report]
end
