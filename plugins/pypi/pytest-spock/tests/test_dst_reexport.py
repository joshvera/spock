from __future__ import annotations

import pytest_spock
import pytest_spock.dst as pytest_dst
import spock_trace.dst as core_dst


def test_pytest_spock_reexports_all_dst_symbols() -> None:
    assert pytest_spock.dst is pytest_dst
    assert "dst" in pytest_spock.__all__
    for name in core_dst.__all__:
        assert name in pytest_dst.__all__, f"missing {name} in pytest_spock.dst.__all__"
        assert getattr(pytest_dst, name) is getattr(core_dst, name)


def test_pytest_spock_dst_smoke() -> None:
    rng = pytest_dst.Rng(123)
    assert rng.next_u64() == core_dst.Rng(123).next_u64()

    box = {"n": 0}
    barrier = pytest_dst.Barrier(parties=2, rng=rng)

    def inc():
        cur = box["n"]
        yield barrier.arrive("mid")
        box["n"] = cur + 1
        return box["n"]

    res = barrier.run([inc(), inc()])
    assert res == [1, 1]
    assert box["n"] == 1
