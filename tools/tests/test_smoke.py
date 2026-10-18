import arrtools


def test_package_is_importable_and_versioned() -> None:
    assert arrtools.__version__ == "0.1.0"
