"""Run the shipped CLI against a loopback implementation of the Roblox endpoints."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit
from xml.etree import ElementTree as XML

args = argparse.ArgumentParser(add_help=False)
args.add_argument("--binary", required=True, type=Path)
options, remaining = args.parse_known_args()
BINARY = options.binary.resolve()
PRODUCTS = "/developer-products/v2/universes/101/developer-products"
UNIVERSE = "/cloud/v2/universes/101"


class API(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, value, status=200):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = urlsplit(self.path).path
        db = self.server
        if path.startswith("/rivet-state/"):
            if path not in db.objects:
                return self.reply({}, 404)
            data = db.objects[path]
            self.send_response(200)
            self.send_header("ETag", '"' + hashlib.md5(data).hexdigest() + '"')
            self.send_header("Last-Modified", self.date_time_string())
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        if path == "/public/badges/v1/universes/101/badges":
            return self.reply({"data": list(db.badges.values())})
        if path == "/public/badges/v1/universes/101/free-badges-quota":
            return self.reply(0)
        if path == "/assets/v1/operations/image-op":
            return self.reply({"done": True, "response": {"assetId": "403", "moderationResult": {"moderationState": "Reviewing"}}})
        if path == "/assets/v1/assets/403":
            return self.reply({"assetId": "403", "moderationResult": {"moderationState": "Approved"}})
        if path == "/assets/v1/assets/201":
            return self.reply(db.media)
        if path == PRODUCTS + "/creator":
            return self.reply({"developerProducts": list(db.products.values())})
        if path == UNIVERSE:
            return self.reply({"rootPlace": "universes/101/places/201", "visibility": "PRIVATE", "user": "users/1", **db.settings})
        if path in (UNIVERSE + "/places/201", UNIVERSE + "/places/202"):
            return self.reply({"path": path.removeprefix("/cloud/v2/")})
        if path.startswith("/assets/v1/operations/"):
            idx = int(path.rsplit("/", 1)[1])
            pid, _ = db.uploads[idx - 1]
            if pid == db.fail_place:
                db.fail_place = None
                return self.reply({"done": True, "error": {"message": "mock terminal failure"}})
            return self.reply({"done": True, "response": {"assetId": pid, "revisionId": str(idx), "isPublished": True}})
        return self.reply({"unknown": self.path}, 404)

    def body(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        ctype = self.headers.get_content_type()
        if ctype == "application/json":
            return json.loads(body)
        message = BytesParser(policy=policy.default).parsebytes(
            ("Content-Type: " + self.headers["Content-Type"] + "\r\n\r\n").encode() + body)
        return {part.get_param("name", header="content-disposition"): part.get_payload(decode=True)
                for part in message.iter_parts()}

    def do_POST(self):
        path = urlsplit(self.path).path
        if path == "/legacy-badges/v1/universes/101/badges":
            form = self.body()
            if form["expectedCost"] != b"100" or form["isActive"] != b"false":
                return self.reply({"error": "badge cost or activation"}, 400)
            self.server.badges["912"] = {"id": 912, "name": form["name"].decode(), "enabled": False}
            return self.reply(self.server.badges["912"])
        if path == "/assets/v1/assets":
            self.body()
            self.server.image_uploads += 1
            return self.reply({"path": "operations/image-op"})
        if path == PRODUCTS:
            payload = self.body()
            pid = str(8000 + len(self.server.products))
            self.server.products[pid] = {"productId": pid, "universeId": "101", "name": payload["name"].decode(),
                "isForSale": payload["isForSale"] == b"true",
                "priceInformation": {"defaultPriceInRobux": int(payload["price"])}}
            return self.reply(self.server.products[pid])
        if path == UNIVERSE + ":restartServers":
            self.server.restarts += 1
            return self.reply({})
        self.reply({"unknown": path}, 404)

    def do_PATCH(self):
        path = urlsplit(self.path).path
        body = self.body()
        if path == "/assets/v1/assets/201" and "updateMask=" in self.path:
            self.server.media.update(json.loads(body["request"]))
            return self.reply({})
        if path.startswith(PRODUCTS + "/"):
            row = self.server.products[path.rsplit("/", 1)[1]]
            if "isForSale" in body:
                row["isForSale"] = body["isForSale"] == b"true"
            if "price" in body:
                row["priceInformation"]["defaultPriceInRobux"] = int(body["price"])
            return self.reply({})
        if path.startswith("/assets/v1/assets/"):
            pid = path.rsplit("/", 1)[1]
            if json.loads(body["request"]) != {"assetId": pid, "assetType": "Place", "published": True}:
                return self.reply({"error": "bad publish metadata"}, 400)
            self.server.uploads.append((pid, body["fileContent"]))
            return self.reply({"path": f"operations/{len(self.server.uploads)}"})
        if path == UNIVERSE:
            self.server.settings.update(body)
            return self.reply(self.server.settings)
        self.reply({"unknown": path}, 404)

    def do_PUT(self):
        path = urlsplit(self.path).path
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if not path.startswith("/rivet-state/"):
            return self.reply({}, 404)
        if path.endswith("/lock"):
            if self.headers.get("If-None-Match") != "*":
                return self.reply({}, 400)
            if path in self.server.objects:
                return self.reply({}, 412)
        self.server.objects[path] = data
        self.send_response(200)
        self.send_header("ETag", '"' + hashlib.md5(data).hexdigest() + '"')
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_DELETE(self):
        self.server.objects.pop(urlsplit(self.path).path, None)
        self.reply({})


class Workflow(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.db = ThreadingHTTPServer(("127.0.0.1", 0), API)
        self.db.products = {}
        self.db.objects = {}
        self.db.badges = {}
        self.db.media = {"icon": "assets/old"}
        self.db.image_uploads = 0
        self.db.uploads = []
        self.db.settings = {}
        self.db.restarts = 0
        self.db.fail_place = None
        threading.Thread(target=self.db.serve_forever, daemon=True).start()
        self.addCleanup(self.db.server_close)
        self.addCleanup(self.db.shutdown)
        self.config = {"schemaVersion": 1, "startPlace": "lobby",
            "places": {"lobby": {"file": "lobby.rbxlx"}},
            "environments": {"dev": {"universeId": "101", "places": {"lobby": {"placeId": "201"}}}},
            "products": {"coins100": {"name": "100 Coins", "price": 25}}}
        self.save()

    def save(self):
        (self.root / "rivet.json").write_text(json.dumps(self.config), encoding="utf-8")

    def cli(self, *args, code=0):
        env = {**os.environ, "RIVET_API_KEY_DEV": "fixture", "NO_PROXY": "127.0.0.1",
               "AWS_ACCESS_KEY_ID": "fixture", "AWS_SECRET_ACCESS_KEY": "fixture",
               "AWS_REGION": "us-east-1", "AWS_EC2_METADATA_DISABLED": "true",
               "RIVET_TEST_API_URL": f"http://127.0.0.1:{self.db.server_port}"}
        result = subprocess.run([str(BINARY), *args], cwd=self.root, env=env,
                                capture_output=True, text=True, timeout=25)
        self.assertEqual(result.returncode, code, (args, result.stdout, result.stderr))
        return result.stdout + result.stderr

    def test_external_build_publish_rollback(self):
        self.cli("provision", "--reserve-ids", "--version", "1.4.0")
        module = self.root / "src/shared/deployment.luau"
        self.assertIn('["coins100"] = 8000', module.read_text())
        self.assertIn("src/shared/deployment.luau", (self.root / ".gitignore").read_text())
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.cli("provision", "--reserve-ids")
        self.assertEqual(len(self.db.products), 1)
        # The external build writes a Roblox XML place containing the generated module.
        root = XML.Element("roblox", version="4")
        storage = XML.SubElement(root, "Item", {"class": "ReplicatedStorage", "referent": "RBX0"})
        script = XML.SubElement(storage, "Item", {"class": "ModuleScript", "referent": "RBX1"})
        props = XML.SubElement(script, "Properties")
        XML.SubElement(props, "string", name="Name").text = "Deployment"
        XML.SubElement(props, "ProtectedString", name="Source").text = module.read_text()
        artifact = self.root / "lobby.rbxlx"
        XML.ElementTree(root).write(artifact, encoding="utf-8")
        original = artifact.read_bytes()
        self.cli("deploy")
        self.assertTrue(self.db.products["8000"]["isForSale"])
        self.assertEqual(self.db.uploads, [("201", original)])
        first = json.loads(self.cli("releases"))["releases"][0]
        self.assertEqual(first["artifacts"]["lobby"]["sha256"], hashlib.sha256(original).hexdigest())
        opaque = b"<roblox!\x00\xfe\r\nexact opaque bytes"
        (self.root / "changed.rbxl").write_bytes(opaque)
        self.cli("publish", "--file", "changed.rbxl")
        self.cli("rollback", first["id"])
        self.assertEqual([data for _, data in self.db.uploads], [original, opaque, original])

    def test_rename_retire_and_drift(self):
        self.assertIn("build_required", self.cli("deploy", code=3))
        self.assertFalse(self.db.uploads)
        self.config["products"]["currency"] = self.config["products"].pop("coins100")
        self.config["products"]["currency"].update(movedFrom="coins100", retired=True)
        self.save()
        self.db.products["8000"]["priceInformation"]["defaultPriceInRobux"] = 70
        self.assertIn("70 -> 25", self.cli("plan"))
        self.cli("provision")
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.assertEqual(len(self.db.products), 1)
        self.assertIn('["currency"] = 8000', (self.root / "src/shared/deployment.luau").read_text())

    def test_resume_multi_place(self):
        self.config["places"]["world"] = {"file": "world.rbxl"}
        self.config["environments"]["dev"]["places"]["world"] = {"placeId": "202"}
        self.config["settings"] = {"restartAfterPublish": True}
        self.save()
        for name in ("lobby.rbxlx", "world.rbxl"):
            (self.root / name).write_bytes(name.encode())
        self.db.fail_place = "202"
        self.cli("publish", code=1)
        self.assertEqual(self.db.restarts, 0)
        self.cli("publish")
        self.assertEqual([pid for pid, _ in self.db.uploads], ["201", "202", "202"])
        self.assertEqual(self.db.restarts, 1)

    def test_discover_adopt_and_price_consent(self):
        self.db.products["9111"] = {"productId": "9111", "name": "100 Coins",
            "priceInformation": {"defaultPriceInRobux": 25}, "isForSale": True}
        self.assertIn("9111", self.cli("discover", "product"))
        self.cli("provision", code=1)
        self.cli("adopt", "product", "coins100", "9111")
        self.config["settings"] = {"privateServerPrice": 45, "devices": ["mobile"], "voiceChat": True}
        self.db.settings["privateServerPriceRobux"] = 20
        self.save()
        self.assertIn("accept-private-server-price", self.cli("provision", code=1))
        self.cli("provision", "--accept-private-server-price")
        self.assertTrue(self.db.settings["mobileEnabled"])
        self.assertFalse(self.db.settings["vrEnabled"])
        self.assertEqual(self.db.settings["privateServerPriceRobux"], 45)

    def test_formats_and_duplicate_includes(self):
        (self.root / "rivet.json").unlink()
        for fmt in ("toml", "yaml", "json", "luau"):
            self.cli("init", "--format", fmt, "--universe-id", "101", "--place-id", "201")
            self.cli("generate", "--version", "1.0.0")
            (self.root / f"rivet.{fmt}").unlink()
        self.config["include"] = ["shop.json"]
        (self.root / "shop.json").write_text(json.dumps({"products": self.config["products"]}))
        self.save()
        self.assertIn("duplicate resource", self.cli("plan", code=1))

    def test_badge_budget(self):
        self.config["badges"] = {"welcome": {"name": "Welcome"}}
        self.save()
        self.assertIn("--badge-budget", self.cli("provision", "--reserve-ids", code=1))
        self.assertFalse(self.db.badges)
        self.cli("provision", "--reserve-ids", "--badge-budget", "100")
        self.assertIn('["welcome"] = 912', (self.root / "src/shared/deployment.luau").read_text())

    def test_art_moderation(self):
        self.config["places"]["lobby"]["icon"] = "game.png"
        self.save()
        (self.root / "game.png").write_bytes(b"mock image")
        self.cli("provision")
        self.assertEqual(self.db.media["icon"], "assets/old")
        self.cli("provision")
        self.assertEqual(self.db.media["icon"], "assets/403")
        self.assertEqual(self.db.image_uploads, 1)

    def test_s3_lock_and_stateless_runner(self):
        self.config["state"] = {"bucket": "rivet-state", "prefix": "test",
            "endpoint": f"http://127.0.0.1:{self.db.server_port}", "region": "us-east-1"}
        self.save()
        lock = "/rivet-state/test/universes/101/lock"
        self.db.objects[lock] = b"another runner"
        self.assertIn("exclusive S3 state lock", self.cli("provision", code=1))
        self.assertEqual(self.db.objects.pop(lock), b"another runner")
        self.cli("provision", "--reserve-ids")
        generated = self.root / "src/shared/deployment.luau"
        generated.unlink()
        self.cli("generate")
        self.assertIn('["coins100"] = 8000', generated.read_text())
        self.assertNotIn(lock, self.db.objects)
        self.assertFalse((self.root / ".rivet").exists())


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
