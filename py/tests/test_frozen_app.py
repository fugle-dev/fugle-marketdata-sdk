"""Tools that bundle an application find every Python module of the package.

PyInstaller and the like follow the ``import`` statements in Python source. A
module that only the native extension imports is left out of the bundle, and the
call that needs it raises ``ModuleNotFoundError`` there (#446).
"""
import modulefinder
import pathlib

import fugle_marketdata

PACKAGE = pathlib.Path(fugle_marketdata.__file__).parent


def test_the_package_imports_all_of_its_modules():
    # Only the package's own directory: the standard library is not followed.
    finder = modulefinder.ModuleFinder([str(PACKAGE.parent)])
    finder.import_hook("fugle_marketdata")
    modules = {
        "fugle_marketdata." + path.stem for path in PACKAGE.glob("*.py") if path.stem != "__init__"
    }
    assert "fugle_marketdata._coroutine" in modules
    assert modules <= set(finder.modules)
