"""Check the bundled editor schema against real configurations and environment overrides."""
import json
from pathlib import Path
import tomllib
import unittest

from jsonschema import Draft4Validator
import yaml


ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
SCHEMA = json.loads((ROOT / f"schemas/v{VERSION}/rivet.schema.json").read_text(encoding="utf-8"))


class EditorSchema(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Draft4Validator.check_schema(SCHEMA)
        cls.validator = Draft4Validator(SCHEMA)

    def test_full_project_and_include(self):
        for path in (ROOT / "examples/full").glob("*.yaml"):
            with self.subTest(file=path.name):
                self.validator.validate(yaml.safe_load(path.read_text(encoding="utf-8")))

    def test_shared_fields_and_partial_overrides(self):
        self.validator.validate({
            "$schema": "./rivet.schema.json",
            "schemaVersion": 1, "startPlace": "main", "include": ["products.json"],
            "state": {"bucket": "legacy-s3-state"},
            "places": {"main": {"file": "dist/{env}/main.rbxl"}},
            "products": {"coins": {"name": "Coins", "price": 10}},
            "environments": {"dev": {
                "universeId": "123", "places": {"main": {"placeId": 456}},
                "state": {"backend": "gist"}, "products": {"coins": {"price": 20}},
                "listing": {"socialLinks": {}, "homeThumbnails": []},
            }},
        })

    def test_fields_suggested_per_resource(self):
        cases = [
            ({"products": {"coins": {"trials": True}}}, False),
            ({"products": {"coins": {"retired": True}}}, False),
            ({"products": {"coins": {"onSale": False}}}, False),
            ({"gamePasses": {"vip": {"onSale": True}}}, False),
            ({"gamePasses": {"vip": {"price": None}}}, True),
            ({"products": {"coins": {"name": "Coins"}}}, True),
            ({"gamePasses": {"vip": {"trials": True}}}, True),
            ({"badges": {"welcome": {"price": 25}}}, False),
            ({"settings": {"devices": ["phone"]}}, False),
            ({"listing": {"homeThumbnails": [{"file": "image.png", "videoAssetId": 42}]}}, False),
            ({"listing": {"socialLinks": {"example": {"title": "test", "uri": "x"}}}}, False),
            ({"places": {"lobby": {"placeId": "0123"}}}, False),
            ({"setings": {}}, False),
        ]
        for resource, valid in cases:
            for document in (resource, {"environments": {"production": resource}}):
                with self.subTest(doc=document):
                    self.assertEqual(self.validator.is_valid(document), valid)


if __name__ == "__main__":
    unittest.main()
