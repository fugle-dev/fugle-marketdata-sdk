"""Every REST date parameter takes a ``datetime.date`` as well as a string (#489).

A ``datetime.datetime`` is a ``date`` to ``isinstance``, but is refused: its
time would be dropped without a word, and its date depends on the time zone
(``datetime.now(timezone.utc)`` is still yesterday in the morning in Taipei).

The methods and their date parameters come from the module itself, so a new one
is covered without being listed here.
"""
import datetime
import inspect

import pytest

from fugle_marketdata import RestClient
from tests.rest_loopback import RestLoopbackServer
from tests.test_rest_query_params import last_request
from tests.test_rest_signatures import METHODS

DAY = datetime.date(2026, 8, 1)
TEXT = "2026-08-01"

# keyword -> the name the API takes
WIRE = {"from_date": "from", "to_date": "to", "start_date": "start_date", "end_date": "end_date", "date": "date"}
# The API's own names and the 2.x alias, which arrive through ``**_extra``.
ALIASES = {"from_date": ["from", "from_"], "to_date": ["to"]}


def _date_params():
    for cls, name, method in METHODS:
        for param in inspect.signature(method).parameters:
            if param == "date" or param.endswith("_date"):
                for keyword in [param] + ALIASES.get(param, []):
                    yield pytest.param(cls, name, keyword, WIRE[param], id=f"{cls}.{name}-{keyword}")


CASES = list(_date_params())

ATTRS = {
    "StockHistoricalClient": "stock.historical",
    "StockTechnicalClient": "stock.technical",
    "StockOwnershipClient": "stock.ownership",
    "StockCorporateActionsClient": "stock.corporate_actions",
    "FutOptHistoricalClient": "futopt.historical",
}


@pytest.fixture(scope="module")
def shared_server():
    """One for the module: stopping one takes up to half a second."""
    with RestLoopbackServer(status=200, body={}) as srv:
        yield srv


@pytest.fixture
def requests(shared_server):
    shared_server.requests.clear()
    return shared_server.requests


@pytest.fixture
def client(shared_server):
    return RestClient(api_key="test-key", base_url=shared_server.url)


async def call(client, cls, name, **kwargs):
    obj = client
    for attr in ATTRS[cls].split("."):
        obj = getattr(obj, attr)
    args = [] if cls == "StockCorporateActionsClient" else ["2330"]
    result = getattr(obj, name)(*args, **kwargs)
    return await result if inspect.isawaitable(result) else result


def test_the_reflection_finds_the_date_parameters():
    # 16 methods, each with an _async sibling: historical.candles, 5 technical,
    # 4 ownership and futopt candles with 5 spellings; 3 corporate actions with
    # 2; daily with 1.
    assert len(CASES) == 2 * (11 * 5 + 3 * 2 + 1)


@pytest.mark.parametrize("cls, name, keyword, wire", CASES)
async def test_takes_a_date(client, requests, cls, name, keyword, wire):
    await call(client, cls, name, **{keyword: DAY})
    from_date = last_request(requests)
    await call(client, cls, name, **{keyword: TEXT})
    assert from_date == last_request(requests)
    assert from_date[1][wire] == TEXT


@pytest.mark.parametrize("cls, name, keyword, wire", CASES)
async def test_refuses_a_datetime(client, requests, cls, name, keyword, wire):
    with pytest.raises(TypeError) as err:
        await call(client, cls, name, **{keyword: datetime.datetime(2026, 8, 1, 9, 30)})
    message = str(err.value)
    assert f"argument '{keyword}'" in message
    assert "datetime.datetime" in message and ".date()" in message
    assert requests == []


@pytest.mark.parametrize("keyword", ["from_date", "from_"])
def test_refuses_an_aware_datetime(client, keyword):
    with pytest.raises(TypeError, match="datetime.datetime"):
        client.stock.historical.candles("2330", **{keyword: datetime.datetime.now(datetime.timezone.utc)})


@pytest.mark.parametrize("keyword", ["from_date", "from_"])
@pytest.mark.parametrize("value", [20260801, datetime.time(9, 30), b"2026-08-01"])
def test_refuses_other_types(client, requests, keyword, value):
    with pytest.raises(TypeError, match=f"argument '{keyword}': .*datetime.date"):
        client.stock.historical.candles("2330", **{keyword: value})
    assert requests == []


def test_a_string_is_sent_as_given(client, requests):
    client.stock.historical.candles("2330", from_date="2026/8/1")
    assert last_request(requests)[1]["from"] == "2026/8/1"


def test_none_is_not_given(client, requests):
    client.stock.historical.candles("2330", from_date=None, **{"to": None})
    assert last_request(requests)[1] == {}


def test_an_early_year_has_four_digits(client, requests):
    client.stock.historical.candles("2330", from_date=datetime.date(987, 1, 2))
    assert last_request(requests)[1]["from"] == "0987-01-02"


def test_a_date_under_two_spellings_is_refused(client):
    with pytest.raises(TypeError, match="got multiple values for from_date"):
        client.stock.historical.candles("2330", from_date=DAY, from_=DAY)
