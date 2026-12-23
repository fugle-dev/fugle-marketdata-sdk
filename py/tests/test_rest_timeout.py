"""``request_timeout_ms`` of ``RestClient`` (#444)."""
import asyncio
import threading
import time

import pytest

from fugle_marketdata import ConfigError, RestClient, TimeoutError as SdkTimeoutError
from tests.rest_loopback import RestLoopbackServer
from tests.test_proxy_env import ConnectProxy, run


@pytest.fixture
def silent():
    """A server that answers no request until the test ends."""
    done = threading.Event()
    with RestLoopbackServer(before_reply=lambda _path: done.wait(20)) as server:
        yield server
        done.set()


def assert_about_a_second(start):
    assert 0.9 <= time.monotonic() - start < 10


def test_a_request_without_an_answer_times_out(silent):
    client = RestClient(api_key="k", base_url=silent.url, request_timeout_ms=1000)
    start = time.monotonic()
    with pytest.raises(SdkTimeoutError) as caught:
        client.stock.intraday.quote(symbol="2330")
    assert_about_a_second(start)
    assert caught.value.code == 3001


def test_an_async_request_times_out(silent):
    client = RestClient(api_key="k", base_url=silent.url, request_timeout_ms=1000)
    start = time.monotonic()

    async def main():
        await client.stock.intraday.quote_async(symbol="2330")

    with pytest.raises(SdkTimeoutError) as caught:
        asyncio.run(main())
    assert_about_a_second(start)
    assert caught.value.code == 3001


@pytest.mark.parametrize("options", [{}, {"request_timeout_ms": None}, {"request_timeout_ms": 10000}])
def test_a_slow_answer_within_the_timeout_arrives(options):
    with RestLoopbackServer(200, {"symbol": "2330"}, before_reply=lambda _path: time.sleep(1.2)) as server:
        client = RestClient(api_key="k", base_url=server.url, **options)
        assert client.stock.intraday.quote(symbol="2330")["symbol"] == "2330"


@pytest.mark.parametrize("value", [0, -1, -(2**63)])
def test_zero_and_negative_are_config_errors(value):
    with pytest.raises(ConfigError) as caught:
        RestClient(api_key="k", request_timeout_ms=value)
    assert caught.value.code == 1004
    assert "request_timeout_ms must be greater than 0, got %d" % value in str(caught.value)


@pytest.mark.parametrize("value", [1, 2**63 - 1])
def test_the_limits_are_accepted(value):
    RestClient(api_key="k", request_timeout_ms=value)


@pytest.mark.parametrize("value", ["1000", 1.5])
def test_other_types_are_type_errors(value):
    with pytest.raises(TypeError):
        RestClient(api_key="k", request_timeout_ms=value)


def test_a_request_through_a_proxy_times_out(silent):
    proxy = ConnectProxy()
    port = silent.url.rsplit(":", 1)[1]
    try:
        out = run(
            "import time\n"
            "client = RestClient(api_key='k', base_url=URL, request_timeout_ms=1000)\n"
            "start = time.monotonic()\n"
            "try:\n"
            "    client.stock.intraday.quote(symbol='2330')\n"
            "except MarketDataError as error:\n"
            "    print(error.code, 0.9 <= time.monotonic() - start < 10)\n",
            "http://proxied.test:%s" % port,
            HTTP_PROXY="http://" + proxy.address,
        )
    finally:
        proxy.close()
    assert out.split() == ["3001", "True"]
    assert proxy.requests == [("CONNECT proxied.test:%s HTTP/1.1" % port, None)]
