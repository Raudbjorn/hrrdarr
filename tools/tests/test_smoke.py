import rrtools


def test_package_is_importable_and_versioned() -> None:
    assert rrtools.__version__ == "0.1.0"
