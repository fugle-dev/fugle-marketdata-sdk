"""``base_url=""`` is the default endpoint, as in 2.x (#415)."""
import pytest

from fugle_marketdata import RestClient, WebSocketClient


def test_rest_client():
    client = RestClient(api_key="test-key", base_url="")
    assert client.base_url == RestClient(api_key="test-key").base_url
    assert client.base_url == "https://api.fugle.tw/marketdata/v1.0"


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_websocket_client(product):
    empty = getattr(WebSocketClient(api_key="test-key", base_url=""), product)
    default = getattr(WebSocketClient(api_key="test-key"), product)
    assert empty.url == default.url
    assert empty.url.startswith("wss://api.fugle.tw/marketdata/")
