"""The package is installed in the project environment."""

import mlx_console


def test_the_package_has_a_version():
    assert isinstance(mlx_console.__version__, str)
    assert mlx_console.__version__
