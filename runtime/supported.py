"""Writes supported.json: the model types that the installed packages can run.

mlx-console reads it to know which models it can list for each role.
"""

import json
import pathlib
import re

import mlx_lm.utils
import mlx_vlm.utils

HERE = pathlib.Path(__file__).parent
MODEL = r"^class Model\b|^from \S+ import .*\bModel\b|^    Model,$"


def names(package, pattern):
    """The model modules whose code matches the pattern."""
    folder = pathlib.Path(package.__file__).parent / "models"
    found = set()
    for file in folder.rglob("*.py"):
        if re.search(pattern, file.read_text(), re.MULTILINE):
            found.add(file.relative_to(folder).parts[0].removesuffix(".py"))
    return found


def with_other_names(found, other_names):
    return sorted(found | {name for name, module in other_names.items() if module in found})


chat = names(mlx_lm, MODEL)
# This one answers questions about sound only, and the API here takes text and images.
decisions = names(mlx_vlm, r"^    decision_types = ") - {"qwen_audio_jev"}
types = {
    # Chat models for mlx_lm.server.
    "inference": with_other_names(chat, mlx_lm.utils.MODEL_REMAPPING),
    # Decision models for mlx_vlm.decision.
    "system1": with_other_names(decisions, mlx_vlm.utils.MODEL_REMAPPING),
    # These are decision models when their config.json names the class D1Model.
    "d1": sorted({"lfm2_vl", *mlx_vlm.utils.D1_MODEL_TYPES}),
    # The models that a clef_mlx.py program can load.
    "bases": with_other_names(chat | names(mlx_vlm, MODEL), mlx_vlm.utils.MODEL_REMAPPING),
}
(HERE / "supported.json").write_text(json.dumps(types) + "\n")
