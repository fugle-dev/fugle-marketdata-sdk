"""Everything the type stub declares can be imported from the package (#489).

The stub used to declare ``StockHistoricalClient`` and five more classes the
package did not export: a type checker took the import, and it raised
``ImportError``.
"""
import ast
import inspect
import pathlib

import pytest

import fugle_marketdata

STUB = pathlib.Path(fugle_marketdata.__file__).with_name("__init__.pyi")
CLASSES = [
    node.name
    for node in ast.parse(STUB.read_text(encoding="utf-8")).body
    if isinstance(node, ast.ClassDef) and not node.name.startswith("_")
]


def test_the_stub_declares_the_sub_clients():
    assert {
        "StockIntradayClient",
        "StockHistoricalClient",
        "StockSnapshotClient",
        "StockTechnicalClient",
        "StockOwnershipClient",
        "StockCorporateActionsClient",
        "FutOptIntradayClient",
        "FutOptHistoricalClient",
    } <= set(CLASSES)


@pytest.mark.parametrize("name", CLASSES)
def test_stub_class_is_exported(name):
    assert inspect.isclass(getattr(fugle_marketdata, name, None)), f"cannot import {name}"
    assert name in fugle_marketdata.__all__


def test_exported_sub_clients_are_the_ones_a_client_has():
    client = fugle_marketdata.RestClient(api_key="k")
    assert type(client.stock.historical) is fugle_marketdata.StockHistoricalClient
    assert type(client.stock.snapshot) is fugle_marketdata.StockSnapshotClient
    assert type(client.stock.technical) is fugle_marketdata.StockTechnicalClient
    assert type(client.stock.ownership) is fugle_marketdata.StockOwnershipClient
    assert type(client.stock.corporate_actions) is fugle_marketdata.StockCorporateActionsClient
    assert type(client.futopt.historical) is fugle_marketdata.FutOptHistoricalClient
