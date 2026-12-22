"""The registry reader turns models.toml into typed objects."""

import pytest

from helpers import REPO_REGISTRY
from mlx_console.registry import Model, RegistryError, load_registry


def test_the_repo_registry_has_three_models_and_two_slots():
    registry = load_registry(REPO_REGISTRY)
    assert sorted(registry.models) == ["clef", "clef-flash", "qwen-chat"]
    assert registry.models["qwen-chat"] == Model(
        model_id="qwen-chat",
        hf_repo="mlx-community/Qwen3.6-35B-A3B-8bit",
        revision="e06a74e6236a60c8367e1a3214e83d8b61b637b0",
        runtime="mlx-lm",
        local_port=8003,
        tailnet_port=9443,
    )
    assert registry.models["clef"].local_port == 8001
    assert registry.models["clef-flash"].tailnet_port == 8444
    assert registry.slots["decision"].models == ("clef", "clef-flash")
    assert registry.slots["decision"].default == "clef"
    assert registry.slots["chat"].models == ("qwen-chat",)


def test_a_slot_that_names_an_unknown_model_is_an_error(tmp_path):
    bad = tmp_path / "models.toml"
    bad.write_text(
        '[models.clef]\n'
        'hf_repo = "mlx-community/clef-8bit"\n'
        'revision = "aaaa"\n'
        'runtime = "clef"\n'
        'local_port = 8001\n'
        'tailnet_port = 8443\n'
        '[slots.decision]\n'
        'models = ["ghost"]\n'
        'default = "ghost"\n'
    )
    with pytest.raises(RegistryError, match="ghost"):
        load_registry(bad)


def test_two_models_on_one_local_port_is_an_error(tmp_path):
    bad = tmp_path / "models.toml"
    bad.write_text(
        '[models.a]\n'
        'hf_repo = "x/a"\nrevision = "1"\nruntime = "clef"\n'
        'local_port = 8001\ntailnet_port = 8443\n'
        '[models.b]\n'
        'hf_repo = "x/b"\nrevision = "2"\nruntime = "clef"\n'
        'local_port = 8001\ntailnet_port = 8444\n'
        '[slots.decision]\nmodels = ["a", "b"]\ndefault = "a"\n'
    )
    with pytest.raises(RegistryError, match="local_port 8001"):
        load_registry(bad)


def test_a_missing_file_is_an_error(tmp_path):
    with pytest.raises(RegistryError):
        load_registry(tmp_path / "gone.toml")


@pytest.mark.parametrize(
    "text",
    [
        '[[models]]\nname = "clef"\n',  # an array of tables, not one table for each model
        '[models]\nclef = "mlx-community/clef-8bit"\n',  # a string where a table belongs
        '[models.clef]\nhf_repo = "x/a"\nrevision = "1"\nruntime = "clef"\n'
        'local_port = "eight"\ntailnet_port = 8443\n',  # a port that is not a number
        'slots = []\n',  # a list where the slot tables belong
    ],
)
def test_a_registry_of_the_wrong_shape_is_an_error_not_a_traceback(tmp_path, text):
    """The app prints "no registry: run apply.sh" for every bad file, so every shape
    must raise RegistryError and not leak a TypeError or an AttributeError."""
    bad = tmp_path / "models.toml"
    bad.write_text(text)
    with pytest.raises(RegistryError):
        load_registry(bad)
