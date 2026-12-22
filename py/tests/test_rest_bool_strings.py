"""REST boolean query parameters also take "true" / "false".

2.x put ``**params`` into the query string, so ``adjusted="true"`` worked
there. A boolean parameter, under any of its spellings, now takes a ``bool``
or those two strings in any case, and sends what the ``bool`` would send.
Everything else is still a ``TypeError``.
"""
import ast
import pathlib

import pytest

import fugle_marketdata
from fugle_marketdata import RestClient

from .rest_loopback import RestLoopbackServer

STUB = pathlib.Path(fugle_marketdata.__file__).with_name("__init__.pyi")

# (client, method, positional arguments, parameter, other spellings, query when True)
ODD_LOT = ("odd_lot", ("oddLot",), "type=oddlot")
AFTER_HOURS = ("after_hours", (), "session=afterhours")
AFTER_HOURS_LIST = ("after_hours", (), "session=AFTERHOURS")
IS_TRIAL = ("is_trial", ("isTrial",), "isTrial=true")
CASES = [
    ("stock.intraday", "quote", ("2330",), *ODD_LOT),
    ("stock.intraday", "ticker", ("2330",), *ODD_LOT),
    ("stock.intraday", "candles", ("2330",), *ODD_LOT),
    ("stock.intraday", "trades", ("2330",), *ODD_LOT),
    ("stock.intraday", "volumes", ("2330",), *ODD_LOT),
    ("stock.intraday", "trades", ("2330",), *IS_TRIAL),
    ("stock.intraday", "tickers", ("EQUITY",), "is_normal", ("isNormal",), "isNormal=true"),
    ("stock.intraday", "tickers", ("EQUITY",), "is_attention", ("isAttention",), "isAttention=true"),
    ("stock.intraday", "tickers", ("EQUITY",), "is_disposition", ("isDisposition",), "isDisposition=true"),
    ("stock.intraday", "tickers", ("EQUITY",), "is_halted", ("isHalted",), "isHalted=true"),
    ("stock.historical", "candles", ("2330",), "adjusted", (), "adjusted=true"),
    ("futopt.intraday", "quote", ("TXFD6",), *AFTER_HOURS),
    ("futopt.intraday", "ticker", ("TXFD6",), *AFTER_HOURS),
    ("futopt.intraday", "candles", ("TXFD6",), *AFTER_HOURS),
    ("futopt.intraday", "trades", ("TXFD6",), *AFTER_HOURS),
    ("futopt.intraday", "volumes", ("TXFD6",), *AFTER_HOURS),
    ("futopt.intraday", "tickers", ("FUTURE",), *AFTER_HOURS_LIST),
    ("futopt.intraday", "products", ("FUTURE",), *AFTER_HOURS_LIST),
    ("futopt.intraday", "trades", ("TXFD6",), *IS_TRIAL),
    ("futopt.intraday", "tickers", ("FUTURE",), "is_spread", ("isSpread",), "isSpread=true"),
    ("futopt.historical", "candles", ("TXF",), *AFTER_HOURS),
    ("futopt.historical", "daily", ("TXF",), *AFTER_HOURS),
]
SPELLED = [
    (client, method, args, spelling, sent)
    for client, method, args, name, aliases, sent in CASES
    for spelling in (name, *aliases)
]
IDS = [f"{client}.{method}-{spelling}" for client, method, _, spelling, _ in SPELLED]

STRINGS = [("true", True), ("True", True), ("TRUE", True), ("false", False), ("False", False), ("FALSE", False)]
INVALID = ["yes", "no", "1", "0", "", " true", "false ", "t", 1, 0, 1.0, [], b"true"]


@pytest.fixture(scope="module")
def server():
    with RestLoopbackServer(status=200, body={}) as running:
        yield running


def bound(server, client, method):
    obj = RestClient(api_key="test-key", base_url=server.url)
    for part in client.split("."):
        obj = getattr(obj, part)
    return getattr(obj, method)


def sent_by(server, call):
    del server.requests[:]
    call()
    assert len(server.requests) == 1
    return server.requests[0]


async def sent_by_async(server, call):
    del server.requests[:]
    await call()
    assert len(server.requests) == 1
    return server.requests[0]


def test_every_boolean_parameter_of_the_stub_is_covered():
    declared = set()
    for cls in ast.parse(STUB.read_text(encoding="utf-8")).body:
        if not (isinstance(cls, ast.ClassDef) and cls.name.startswith(("Stock", "FutOpt"))):
            continue
        if not cls.name.endswith(("IntradayClient", "HistoricalClient")):
            continue
        for fn in cls.body:
            if not isinstance(fn, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            for arg in fn.args.args + fn.args.kwonlyargs:
                if arg.annotation is not None and "_BoolParam" in ast.dump(arg.annotation):
                    declared.add((cls.name, fn.name, arg.arg))
    covered = set()
    for client, method, _, name, _, _ in CASES:
        product, section = client.split(".")
        cls = {"stock": "Stock", "futopt": "FutOpt"}[product] + section.title() + "Client"
        covered |= {(cls, method, name), (cls, method + "_async", name)}
    # WebSocket clients end in the same suffixes but keep plain `bool`.
    assert declared == covered


@pytest.mark.parametrize(("client", "method", "args", "spelling", "sent"), SPELLED, ids=IDS)
def test_string_sends_what_the_bool_sends(server, client, method, args, spelling, sent):
    call = bound(server, client, method)
    by_bool = {flag: sent_by(server, lambda: call(*args, **{spelling: flag})) for flag in (True, False)}
    assert sent in by_bool[True]
    assert sent not in by_bool[False]
    for text, flag in STRINGS:
        assert sent_by(server, lambda: call(*args, **{spelling: text})) == by_bool[flag], text


@pytest.mark.asyncio
@pytest.mark.parametrize(("client", "method", "args", "spelling", "sent"), SPELLED, ids=IDS)
async def test_string_sends_what_the_bool_sends_async(server, client, method, args, spelling, sent):
    call = bound(server, client, method + "_async")
    by_bool = {}
    for flag in (True, False):
        by_bool[flag] = await sent_by_async(server, lambda: call(*args, **{spelling: flag}))
    assert sent in by_bool[True]
    assert sent not in by_bool[False]
    for text, flag in STRINGS:
        assert await sent_by_async(server, lambda: call(*args, **{spelling: text})) == by_bool[flag], text


@pytest.mark.parametrize("suffix", ["", "_async"])
@pytest.mark.parametrize(("client", "method", "args", "spelling", "sent"), SPELLED, ids=IDS)
def test_other_values_are_type_errors(server, client, method, args, spelling, sent, suffix):
    call = bound(server, client, method + suffix)
    del server.requests[:]
    for value in INVALID:
        # Raised by the call itself, so the async form needs no event loop.
        with pytest.raises(TypeError) as err:
            call(*args, **{spelling: value})
        message = str(err.value)
        assert f"{client}.{method}() argument '{spelling}': " in message, value
        assert "expected True, False, 'true' or 'false'" in message, value
    assert server.requests == []


def test_the_2x_call_shape(server):
    call = bound(server, "stock.historical", "candles")
    url = sent_by(server, lambda: call(**{"symbol": "2412", "adjusted": "true"}))
    assert url.endswith("/stock/historical/candles/2412?adjusted=true")


def test_a_false_string_is_still_a_given_value(server):
    # "false" is False, not "not given", so it clashes with the wire spelling.
    call = bound(server, "stock.intraday", "ticker")
    with pytest.raises(TypeError, match="got multiple values for odd_lot"):
        call("2330", odd_lot="false", type="oddlot")


def test_wire_spellings_keep_their_literals(server):
    # `type` and `session` are strings of their own, not booleans.
    with pytest.raises(ValueError, match="must be 'oddlot'"):
        bound(server, "stock.intraday", "ticker")("2330", type="true")
    with pytest.raises(ValueError, match="must be 'afterhours'"):
        bound(server, "futopt.intraday", "quote")("TXFD6", session="true")
