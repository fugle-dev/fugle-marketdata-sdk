"""What every REST method puts on the wire, byte for byte (#565).

Recorded from the implementation that chained core's typed builders, before
the methods moved to core's parameter table, so that the move cannot change a
path, a query string, the order of its keys, or which error comes first. Each
case runs through the blocking method and its ``_async`` sibling.
"""
import asyncio
import datetime
import inspect

import pytest

from fugle_marketdata import RestClient

from .rest_loopback import RestLoopbackServer

DAY = datetime.date(2026, 1, 2)
RANGE = {"from_date": "2026-01-01", "to_date": DAY, "timeframe": "D"}
RANGE_QUERY = "from=2026-01-01&to=2026-01-02&timeframe=D"

# (method, args, kwargs, request target after /v1.0). For each endpoint: no
# optional argument, then all of them, given in an order that is not the
# order on the wire.
CASES = [
    ("stock.intraday.tickers", ("EQUITY",), {}, "/stock/intraday/tickers?type=EQUITY"),
    (
        "stock.intraday.tickers",
        ("EQUITY",),
        dict(is_halted="false", is_disposition=False, is_attention=True, is_normal="TRUE",
             industry="24&x=1", market="TSE", exchange="TWSE"),
        "/stock/intraday/tickers?type=EQUITY&exchange=TWSE&market=TSE&industry=24%26x%3D1"
        "&isNormal=true&isAttention=true&isDisposition=false&isHalted=false",
    ),
    ("stock.intraday.ticker", ("2330",), {}, "/stock/intraday/ticker/2330"),
    ("stock.intraday.ticker", ("2330",), {"odd_lot": True}, "/stock/intraday/ticker/2330?type=oddlot"),
    ("stock.intraday.quote", ("2330",), {}, "/stock/intraday/quote/2330"),
    ("stock.intraday.quote", ("2330",), {"odd_lot": False}, "/stock/intraday/quote/2330"),
    ("stock.intraday.quote", ("2330",), {"type": "oddlot"}, "/stock/intraday/quote/2330?type=oddlot"),
    ("stock.intraday.quote", ("",), {}, "/stock/intraday/quote/"),
    ("stock.intraday.quote", ("台 積/電",), {}, "/stock/intraday/quote/%E5%8F%B0%20%E7%A9%8D%2F%E9%9B%BB"),
    ("stock.intraday.candles", ("2330",), {}, "/stock/intraday/candles/2330"),
    (
        "stock.intraday.candles",
        ("2330",),
        dict(sort="desc", odd_lot=True, timeframe="5"),
        "/stock/intraday/candles/2330?timeframe=5&type=oddlot&sort=desc",
    ),
    ("stock.intraday.trades", ("2330",), {}, "/stock/intraday/trades/2330"),
    (
        "stock.intraday.trades",
        ("2330",),
        dict(is_trial=False, sort="asc", limit=5, offset=0, odd_lot=True),
        "/stock/intraday/trades/2330?type=oddlot&offset=0&limit=5&sort=asc&isTrial=false",
    ),
    ("stock.intraday.volumes", ("2330",), {}, "/stock/intraday/volumes/2330"),
    ("stock.intraday.volumes", ("2330",), {"oddLot": True}, "/stock/intraday/volumes/2330?type=oddlot"),
    ("stock.historical.candles", ("2330",), {}, "/stock/historical/candles/2330"),
    (
        "stock.historical.candles",
        ("2330",),
        dict(adjusted="true", sort="asc", fields="open,close", **RANGE),
        "/stock/historical/candles/2330?" + RANGE_QUERY + "&fields=open%2Cclose&sort=asc&adjusted=true",
    ),
    ("stock.historical.stats", ("2330",), {}, "/stock/historical/stats/2330"),
    ("stock.snapshot.quotes", ("TSE",), {}, "/stock/snapshot/quotes/TSE"),
    ("stock.snapshot.quotes", ("TSE",), {"type_filter": "COMMONSTOCK"}, "/stock/snapshot/quotes/TSE?type=COMMONSTOCK"),
    ("stock.snapshot.movers", ("TSE",), {}, "/stock/snapshot/movers/TSE"),
    (
        "stock.snapshot.movers",
        ("TSE", "up", "percent"),
        dict(eq=5, lte=1e21, lt=9.25, gte=-0.0, gt=1.0, type_filter="COMMONSTOCK"),
        "/stock/snapshot/movers/TSE?direction=up&change=percent&type=COMMONSTOCK"
        "&gt=1&gte=-0&lt=9.25&lte=1000000000000000000000&eq=5",
    ),
    ("stock.snapshot.actives", ("TSE",), {}, "/stock/snapshot/actives/TSE"),
    (
        "stock.snapshot.actives",
        ("TSE", "volume"),
        {"type_filter": "ALLBUT0999"},
        "/stock/snapshot/actives/TSE?trade=volume&type=ALLBUT0999",
    ),
    ("stock.technical.sma", ("2330",), {}, "/stock/technical/sma/2330"),
    ("stock.technical.sma", ("2330", 20), RANGE, "/stock/technical/sma/2330?" + RANGE_QUERY + "&period=20"),
    ("stock.technical.rsi", ("2330",), {}, "/stock/technical/rsi/2330"),
    ("stock.technical.rsi", ("2330", 14), RANGE, "/stock/technical/rsi/2330?" + RANGE_QUERY + "&period=14"),
    ("stock.technical.kdj", ("2330",), {}, "/stock/technical/kdj/2330"),
    (
        "stock.technical.kdj",
        ("2330", 9, 3, 4),
        RANGE,
        "/stock/technical/kdj/2330?" + RANGE_QUERY + "&rPeriod=9&kPeriod=3&dPeriod=4",
    ),
    ("stock.technical.macd", ("2330",), {}, "/stock/technical/macd/2330"),
    (
        "stock.technical.macd",
        ("2330", 12, 26, 9),
        RANGE,
        "/stock/technical/macd/2330?" + RANGE_QUERY + "&fast=12&slow=26&signal=9",
    ),
    ("stock.technical.bb", ("2330",), {}, "/stock/technical/bb/2330"),
    ("stock.technical.bb", ("2330", 20), RANGE, "/stock/technical/bb/2330?" + RANGE_QUERY + "&period=20"),
    ("stock.corporate_actions.capital_changes", (), {}, "/stock/corporate-actions/capital-changes"),
    (
        "stock.corporate_actions.capital_changes",
        (),
        dict(sort="asc", end_date=DAY, start_date="2026-01-01"),
        "/stock/corporate-actions/capital-changes?start_date=2026-01-01&end_date=2026-01-02&sort=asc",
    ),
    ("stock.corporate_actions.dividends", (), {}, "/stock/corporate-actions/dividends"),
    (
        "stock.corporate_actions.dividends",
        (),
        dict(sort="asc", exchange="TWSE", end_date=DAY, start_date="2026-01-01"),
        "/stock/corporate-actions/dividends?start_date=2026-01-01&end_date=2026-01-02&exchange=TWSE&sort=asc",
    ),
    ("stock.corporate_actions.listing_applicants", (), {}, "/stock/corporate-actions/listing-applicants"),
    (
        "stock.corporate_actions.listing_applicants",
        (),
        dict(sort="asc", exchange="TPEx", end_date=DAY, start_date="2026-01-01"),
        "/stock/corporate-actions/listing-applicants"
        "?start_date=2026-01-01&end_date=2026-01-02&exchange=TPEx&sort=asc",
    ),
    ("futopt.intraday.products", ("FUTURE",), {}, "/futopt/intraday/products?type=FUTURE"),
    (
        "futopt.intraday.products",
        ("options",),
        dict(status="N", after_hours=True, exchange="TAIFEX", contract_type="index"),
        "/futopt/intraday/products?type=OPTION&exchange=TAIFEX&session=AFTERHOURS&contractType=I&status=N",
    ),
    ("futopt.intraday.tickers", ("option",), {}, "/futopt/intraday/tickers?type=OPTION"),
    (
        "futopt.intraday.tickers",
        ("Futures",),
        dict(product="TXF", is_spread=False, contract_type="E", after_hours=True, exchange="TAIFEX"),
        "/futopt/intraday/tickers?type=FUTURE&exchange=TAIFEX&session=AFTERHOURS&product=TXF"
        "&contractType=E&isSpread=false",
    ),
    ("futopt.intraday.ticker", ("TXFA6",), {}, "/futopt/intraday/ticker/TXFA6"),
    ("futopt.intraday.ticker", ("TXFA6",), {"after_hours": True}, "/futopt/intraday/ticker/TXFA6?session=afterhours"),
    ("futopt.intraday.quote", ("TXFA6/TXFB6",), {}, "/futopt/intraday/quote/TXFA6%2FTXFB6"),
    ("futopt.intraday.quote", ("TXFA6",), {"session": "AfterHours"}, "/futopt/intraday/quote/TXFA6?session=afterhours"),
    ("futopt.intraday.quote", ("TXFA6",), {"session": "regular"}, "/futopt/intraday/quote/TXFA6"),
    ("futopt.intraday.candles", ("TXFA6",), {}, "/futopt/intraday/candles/TXFA6"),
    (
        "futopt.intraday.candles",
        ("TXFA6",),
        dict(after_hours=True, timeframe="5"),
        "/futopt/intraday/candles/TXFA6?timeframe=5&session=afterhours",
    ),
    ("futopt.intraday.trades", ("TXFA6",), {}, "/futopt/intraday/trades/TXFA6"),
    (
        "futopt.intraday.trades",
        ("TXFA6",),
        dict(is_trial=True, limit=5, offset=10, after_hours=True),
        "/futopt/intraday/trades/TXFA6?offset=10&limit=5&session=afterhours&isTrial=true",
    ),
    ("futopt.intraday.volumes", ("TXFA6",), {}, "/futopt/intraday/volumes/TXFA6"),
    ("futopt.intraday.volumes", ("TXFA6",), {"after_hours": True}, "/futopt/intraday/volumes/TXFA6?session=afterhours"),
    ("futopt.historical.candles", (), {"product": "TXF"}, "/futopt/historical/candles/TXF"),
    (
        "futopt.historical.candles",
        ("TXO",),
        dict(call_put="C", strike_price=18000.5, sort="asc", fields="open,close", contract_month="1!",
             after_hours=True, **RANGE),
        "/futopt/historical/candles/TXO?from=2026-01-01&to=2026-01-02&contractMonth=1%21"
        "&fields=open%2Cclose&timeframe=D&sort=asc&strikePrice=18000.5&callPut=C&session=afterhours",
    ),
    ("futopt.historical.daily", (), {"symbol": "TXF"}, "/futopt/historical/daily/TXF"),
    (
        "futopt.historical.daily",
        ("TXF",),
        dict(contract_month="202601", after_hours=True, date=DAY),
        "/futopt/historical/daily/TXF?date=2026-01-02&contractMonth=202601&session=afterhours",
    ),
] + [
    case
    for name in ("etf_holdings", "institutional_trades", "director_holdings", "tdcc_distribution")
    for case in [
        (f"stock.ownership.{name}", ("0050",), {}, f"/stock/ownership/{name.replace('_', '-')}/0050"),
        (
            f"stock.ownership.{name}",
            ("0050",),
            {"sort": "desc", "to": DAY, "from_": "2026-01-01"},
            f"/stock/ownership/{name.replace('_', '-')}/0050?from=2026-01-01&to=2026-01-02&sort=desc",
        ),
    ]
]
IDS = [f"{name}-{'some' if kwargs else 'none'}-{i}" for i, (name, _, kwargs, _) in enumerate(CASES)]

# The blocking methods that return a response that is not a JSON object as is;
# the others raise. The same holds for their `_async` siblings.
ANY_JSON = {
    "stock.intraday.tickers",
    "futopt.intraday.products",
    "futopt.intraday.tickers",
    "futopt.intraday.ticker",
}


def method(client, dotted):
    for part in dotted.split("."):
        client = getattr(client, part)
    return client


def call_async(client, dotted, args, kwargs):
    async def run():
        return await method(client, dotted + "_async")(*args, **kwargs)

    return asyncio.run(run())


def call_sync(client, dotted, args, kwargs):
    return method(client, dotted)(*args, **kwargs)


CALLS = pytest.mark.parametrize("call", [call_sync, call_async], ids=["sync", "async"])


@pytest.fixture(scope="module")
def loopback():
    with RestLoopbackServer(status=200, body={}) as server:
        yield server


def test_every_endpoint_is_covered():
    assert len({name for name, *_ in CASES}) == 32


@CALLS
@pytest.mark.parametrize("name, args, kwargs, target", CASES, ids=IDS)
def test_request_target(loopback, call, name, args, kwargs, target):
    loopback.requests.clear()
    client = RestClient(api_key="test-key", base_url=loopback.url)
    assert call(client, name, args, kwargs) == {}
    assert loopback.requests == ["/v1.0" + target]


@CALLS
@pytest.mark.parametrize("name", sorted({name for name, *_ in CASES}))
def test_response_that_is_not_an_object(call, name):
    _, args, kwargs, _ = next(case for case in CASES if case[0] == name)
    with RestLoopbackServer(status=200, body=[1]) as server:
        client = RestClient(api_key="test-key", base_url=server.url)
        if name in ANY_JSON:
            assert call(client, name, args, kwargs) == [1]
        else:
            with pytest.raises(TypeError, match="^Expected a JSON object from the API$"):
                call(client, name, args, kwargs)


# ----- errors raised before anything is sent -----

# Two wrong arguments each: the first one checked is the one reported.
FIRST_ERROR = [
    ("stock.intraday.trades", ("2330",), dict(is_trial=1, odd_lot=1), "'odd_lot'"),
    ("stock.historical.candles", ("2330",), dict(adjusted=1, from_date=1), "'from_date'"),
    ("stock.technical.sma", ("2330",), dict(period="x", to_date=1), None),
    ("futopt.intraday.trades", ("TXFA6",), dict(is_trial=1, after_hours=1), "'after_hours'"),
    ("futopt.historical.candles", ("TXF",), dict(after_hours=1, to_date=1), "'to_date'"),
    ("futopt.historical.candles", (), dict(after_hours=1), "missing required argument"),
    ("futopt.historical.daily", ("TXF",), dict(after_hours=1, date=1), "'date'"),
    # An unknown keyword goes before a wrong value, and both before the
    # check of `type` and `contract_type`.
    ("stock.intraday.quote", ("2330",), dict(odd_lot=1, nope=1), "'nope'"),
    ("futopt.intraday.tickers", ("BOND",), dict(after_hours=1), "'after_hours'"),
    ("futopt.intraday.tickers", ("BOND",), dict(is_spread=1, after_hours=1), "'after_hours'"),
    ("futopt.intraday.products", ("BOND",), dict(nope=1), "'nope'"),
]


@pytest.mark.parametrize("suffix", ["", "_async"])
@pytest.mark.parametrize("name, args, kwargs, message", FIRST_ERROR)
def test_argument_error_is_raised_by_the_call(loopback, suffix, name, args, kwargs, message):
    """By the call itself, before any ``await``."""
    loopback.requests.clear()
    client = RestClient(api_key="test-key", base_url=loopback.url)
    with pytest.raises(TypeError, match=message):
        method(client, name + suffix)(*args, **kwargs)
    assert loopback.requests == []


FUTOPT_VALUE = [
    (("BOND",), {}, "type must be 'FUTURE' or 'OPTION', got 'BOND'"),
    (("bond",), {"contract_type": "z"}, "type must be 'FUTURE' or 'OPTION', got 'BOND'"),
    (("",), {}, "type must be 'FUTURE' or 'OPTION', got ''"),
    # The abbreviations are for the UniFFI bindings only.
    (("F",), {}, "type must be 'FUTURE' or 'OPTION', got 'F'"),
    (("O",), {}, "type must be 'FUTURE' or 'OPTION', got 'O'"),
    (("FUTURE",), {"contract_type": "z"}, "contract_type must be one of I/R/B/C/S/E, got 'Z'"),
    (("FUTURE",), {"contractType": ""}, "contract_type must be one of I/R/B/C/S/E, got ''"),
]


@pytest.mark.parametrize("name", ["products", "tickers"])
@pytest.mark.parametrize("args, kwargs, message", FUTOPT_VALUE)
def test_futopt_value_error(loopback, name, args, kwargs, message):
    loopback.requests.clear()
    intraday = RestClient(api_key="test-key", base_url=loopback.url).futopt.intraday
    with pytest.raises(ValueError) as err:
        getattr(intraday, name)(*args, **kwargs)
    assert (type(err.value), str(err.value)) == (ValueError, message)

    async def run():
        # Calling only makes the coroutine; awaiting it raises.
        coroutine = getattr(intraday, name + "_async")(*args, **kwargs)
        assert inspect.iscoroutine(coroutine)
        with pytest.raises(ValueError) as err:
            await coroutine
        assert (type(err.value), str(err.value)) == (ValueError, message)

    asyncio.run(run())
    assert loopback.requests == []


CONTRACT_TYPES = {
    "I": ["I", "i", "INDEX"], "R": ["R", "rate"], "B": ["B", "Bond"],
    "C": ["C", "currency"], "S": ["S", "stock"], "E": ["E", "etf"],
}


@CALLS
@pytest.mark.parametrize("name", ["products", "tickers"])
def test_futopt_value_spellings(loopback, call, name):
    client = RestClient(api_key="test-key", base_url=loopback.url)
    for sent, spellings in {"FUTURE": ["future", "FUTURES"], "OPTION": ["OPTION", "Options"]}.items():
        for spelling in spellings:
            loopback.requests.clear()
            call(client, f"futopt.intraday.{name}", (spelling,), {})
            assert loopback.requests == [f"/v1.0/futopt/intraday/{name}?type={sent}"]
    for sent, spellings in CONTRACT_TYPES.items():
        for spelling in spellings:
            loopback.requests.clear()
            call(client, f"futopt.intraday.{name}", ("FUTURE",), {"contract_type": spelling})
            assert loopback.requests == [f"/v1.0/futopt/intraday/{name}?type=FUTURE&contractType={sent}"]
