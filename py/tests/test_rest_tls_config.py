"""A custom root certificate ``RestClient`` cannot use is a ``ConfigError``
(1004), like every other bad setting, not a ``ValueError`` (#459)."""
import pytest

from fugle_marketdata import ConfigError, RestClient

CASES = [
    pytest.param(b"-----BEGIN CERTIFICATE-----\nnot base64!!\n-----END CERTIFICATE-----\n", id="malformed"),
    pytest.param(b"", id="empty"),
    pytest.param(b"not a certificate", id="text"),
]


def _assert_config_error(excinfo):
    assert not isinstance(excinfo.value, ValueError)
    assert excinfo.value.code == 1004
    assert excinfo.value.source_kind == "client"
    assert "invalid TLS root cert PEM" in excinfo.value.message


@pytest.mark.parametrize("content", CASES)
def test_bad_root_cert_pem_is_a_config_error(content):
    with pytest.raises(ConfigError) as excinfo:
        RestClient(api_key="test-key", tls_root_cert_pem=content)
    _assert_config_error(excinfo)


@pytest.mark.parametrize("content", CASES)
def test_bad_ca_file_is_a_config_error(content, tmp_path):
    path = tmp_path / "ca.crt"
    path.write_bytes(content)
    with pytest.raises(ConfigError) as excinfo:
        RestClient(api_key="test-key", tls_ca_file=str(path))
    _assert_config_error(excinfo)
