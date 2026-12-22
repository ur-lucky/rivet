"""Run the shipped CLI against a loopback implementation of the Roblox endpoints."""
import argparse
import gzip
import hashlib
import json
import os
import re
import shlex
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit
from xml.etree import ElementTree as XML

args = argparse.ArgumentParser(add_help=False)
args.add_argument("--binary", required=True, type=Path)
options, remaining = args.parse_known_args()
BINARY = options.binary.resolve()
PRODUCTS = "/developer-products/v2/universes/101/developer-products"
PASSES = "/game-passes/v1/universes/101/game-passes"
UNIVERSE = "/cloud/v2/universes/101"


class API(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def parse_request(self):
        if not super().parse_request():
            return False
        if self.server.credential_requests is not None:
            self.server.credential_requests.append(
                (self.command, urlsplit(self.path).path, self.headers.get_all("x-api-key", [])))
        return True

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
        if path.startswith("/place-version-history-api/v1/"):
            pid = path.split("/")[3]
            query = parse_qs(urlsplit(self.path).query)
            if query.get("isPublished") != ["true"]:
                return self.reply({}, 400)
            if pid == db.deny_history:
                return self.reply({}, 403)
            if db.bad_history:
                return self.reply({"placeVersions": [], "hasMore": True})
            if pid == db.hidden_history_place and db.hidden_history_reads:
                db.hidden_history_reads -= 1
                return self.reply({"placeVersions": [], "hasMore": False})
            latest = max((int(v) for (k, v), (pub, _) in db.history.items() if k == pid and pub), default=0)
            current = db.live_versions.get(pid, str(latest))
            rows = [{"version": v, "isPublished": pub, "publishStatus": (1 if v == current else 2) if pub else 0}
                    for (k, v), (pub, _) in db.history.items() if k == pid]
            if db.omit_publish_status:
                for row in rows:
                    del row["publishStatus"]
            return self.reply({"placeVersions": rows, "nextCursor": "end-of-history", "hasMore": False})
        if path.startswith("/asset-delivery-api/v1/assetId/"):
            parts = path.split("/")
            pid, version = parts[4], parts[6]
            db.downloads.append((pid, version))
            if db.deny_download == pid or (pid, version) not in db.history:
                return self.reply({}, 403)
            return self.reply({"location": f"http://127.0.0.1:{db.server_port}/cdn/{pid}/{version}"})
        if path.startswith("/cdn/"):
            if self.headers.get("x-api-key"):
                return self.reply({}, 403)
            _, _, pid, version = path.split("/")
            data = gzip.compress(db.history[pid, version][1])
            if db.supersede_on_download == (pid, version):
                db.supersede_on_download = None
                new_version = str(int(version) + 1)
                db.history[pid, new_version] = True, b"<roblox>newer Studio publish</roblox>"
                db.live_versions[pid] = new_version
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Encoding", "gzip")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        if path.startswith("/rivet-state/"):
            if path not in db.objects:
                return self.reply({}, 404)
            if path == getattr(db, "replace_lock", None):
                db.replace_lock = None
                db.objects[path] = b"new owner"
            data = db.objects[path]
            self.send_response(200)
            self.send_header("ETag", '"' + hashlib.md5(data).hexdigest() + '"')
            self.send_header("Last-Modified", self.date_time_string())
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        if path == "/public/badges/v1/universes/101/badges":
            return self.reply({"data": [b for b in db.badges.values() if b["enabled"]]})
        if path.startswith("/public/badges/v1/badges/"):
            row = db.badges.get(path.rsplit("/", 1)[1])
            return self.reply(row or {}, 200 if row else 404)
        if path == "/public/badges/v1/universes/101/free-badges-quota":
            return self.reply(0)
        if path == "/assets/v1/operations/image-op":
            if db.image_error:
                return self.reply({"done": True, "error": db.image_error})
            return self.reply({"done": True, "response": {"assetId": "403", "moderationResult": {"moderationState": "Reviewing"}}})
        if path == "/assets/v1/assets/403":
            return self.reply({"assetId": "403", "assetType": "Image", "moderationResult": {"moderationState": "Approved"}})
        if path == "/assets/v1/assets/201":
            return self.reply(db.media)
        if path == "/thumbnail-personalization-api/v1/universes/101/thumbnails":
            return self.reply({"homepageThumbnails": db.home_thumbnails})
        if path == "/thumbnail-personalization-api/v1/universes/101/personalization":
            return self.reply({"personalizedConfigs": []})
        if path == PASSES + "/creator":
            return self.reply({"gamePasses": list(db.game_passes.values())})
        if path == PRODUCTS + "/creator":
            return self.reply({"developerProducts": list(db.products.values())})
        if path.startswith((PRODUCTS + "/", PASSES + "/")) and path.endswith("/creator"):
            rows = db.products if path.startswith(PRODUCTS + "/") else db.game_passes
            row = rows.get(path.split("/")[-2])
            return self.reply(row or {}, 200 if row else 404)
        if path == UNIVERSE:
            return self.reply({"rootPlace": "universes/101/places/201", "visibility": "PRIVATE", "user": "users/1", **db.settings})
        if path in (UNIVERSE + "/places/201", UNIVERSE + "/places/202"):
            if db.verify_gate:
                db.verify_gate[0].set()
                db.verify_gate[1].wait(10)
            return self.reply({"path": path.removeprefix("/cloud/v2/"), **db.place_settings.get(path, {})})
        if path.startswith("/assets/v1/operations/"):
            if db.expired_operation:
                return self.reply({}, 404)
            if db.poll_unavailable:
                return self.reply({}, 503)
            idx = int(path.rsplit("/", 1)[1])
            if db.pending_op:
                return self.reply({"done": False})
            pid, _ = db.uploads[idx - 1]
            if pid == db.fail_place:
                db.fail_place = None
                return self.reply({"done": True, "error": {"message": "mock terminal failure"}})
            if idx not in db.confirmations:
                self.commit_upload(idx)
                if db.external_change:
                    other, nonce = db.external_change
                    db.history[other, nonce] = True, b"<roblox!studio"
                    db.live_versions[other] = nonce
                    db.external_change = None
            return self.reply({"done": True, "response": {"assetId": pid, "revisionId": db.confirmations[idx], "isPublished": True}})
        return self.reply({"unknown": self.path}, 404)

    def commit_upload(self, idx):
        db = self.server
        pid, data = db.uploads[idx - 1]
        version = str(1 + max((int(v) for k, v in db.history if k == pid), default=0))
        db.confirmations[idx] = version
        db.history[pid, version] = True, data
        db.live_versions[pid] = version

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
            self.server.badge_costs.append(form["expectedCost"])
            if form["expectedCost"] != b"100" or form["isActive"] != b"false":
                return self.reply({"error": "badge cost or activation"}, 400)
            self.server.badges["912"] = {"id": 912, "name": form["name"].decode(), "enabled": False,
                                         "awardingUniverse": {"id": 101}}
            if self.server.uncertain_badge:
                return self.reply({}, 500)
            return self.reply(self.server.badges["912"])
        if path == "/assets/v1/assets":
            self.body()
            self.server.image_uploads += 1
            return self.reply({"path": self.server.image_operation}, self.server.image_status)
        if path.endswith("/universes/101/thumbnails/uploads"):
            self.body()
            self.server.home_uploads += 1
            return self.reply({"fileToOperationIdDict": {"home.png": "home-op"}}, self.server.home_status)
        if path.endswith("/universes/101/personalization/create"):
            self.server.home_active = self.body()["homepageThumbnailIds"]
            return self.reply({})
        if path in (PRODUCTS, PASSES):
            payload = self.body()
            rows, id_field, offset = ((self.server.products, "productId", 8000) if path == PRODUCTS
                                      else (self.server.game_passes, "gamePassId", 9000))
            pid = str(offset + len(rows))
            rows[pid] = {id_field: pid, "universeId": "101", "name": payload["name"].decode(),
                "isForSale": payload["isForSale"] == b"true",
                "priceInformation": {"defaultPriceInRobux": int(payload["price"]) if "price" in payload else None}}
            if "imageFile" in payload:
                rows[pid]["iconImageAssetId" if path == PRODUCTS else "iconAssetId"] = "10001"
            return self.reply(rows[pid])
        if path == UNIVERSE + ":restartServers":
            if self.server.reject_restart:
                return self.reply({}, 403)
            self.server.restarts += 1
            return self.reply({}, 500 if self.server.uncertain_restart else 200)
        self.reply({"unknown": path}, 404)

    def do_PATCH(self):
        path = urlsplit(self.path).path
        if path == "/assets/v1/assets/201" and "updateMask=" not in self.path:
            self.server.requests_started += 1
            if self.server.interrupt == "reject":
                self.reply({"message": "fixture rejected before upload"}, 413)
                # Deliver the response before reading the body. Drain in-flight
                # bytes afterward so closing with unread data cannot reset TCP
                # and discard the response on macOS. The drop case tests a reset.
                self.wfile.flush()
                try:
                    self.rfile.read(int(self.headers["Content-Length"]))
                except ConnectionResetError:
                    pass
                return
            if self.server.interrupt == "drop":
                self.rfile.read(128)
                self.close_connection = True
                return
        body = self.body()
        if path == "/legacy-badges/v1/badges/912":
            self.server.badges["912"].update(body)
            return self.reply({})
        if path == "/assets/v1/assets/201" and "updateMask=" in self.path:
            self.server.media.update(json.loads(body["request"]))
            return self.reply({})
        if path.startswith((PRODUCTS + "/", PASSES + "/")):
            products = path.startswith(PRODUCTS + "/")
            rows = self.server.products if products else self.server.game_passes
            row = rows[path.rsplit("/", 1)[1]]
            if "imageFile" in body:
                self.server.product_icon_updates += 1
                row["iconImageAssetId" if products else "iconAssetId"] = str(10001 + self.server.product_icon_updates)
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
            if self.server.reject_upload:
                return self.reply({"error": "rejected upload"}, 400)
            if self.server.lose_response_for == pid:
                self.server.lose_response_for = None
                self.commit_upload(len(self.server.uploads))
                return self.reply({}, 500)
            if self.server.uncertain_upload:
                return self.reply({}, 500)
            return self.reply({"path": f"operations/{len(self.server.uploads)}"})
        if path in (UNIVERSE + "/places/201", UNIVERSE + "/places/202"):
            self.server.place_settings.setdefault(path, {}).update(body)
            self.server.settings_writes.append(path)
            return self.reply({})
        if path == UNIVERSE:
            self.server.settings_writes.append(path)
            self.server.settings.update(body)
            return self.reply(self.server.settings)
        self.reply({"unknown": path}, 404)

    def do_PUT(self):
        path = urlsplit(self.path).path
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if not path.startswith("/rivet-state/"):
            return self.reply({}, 404)
        if path == getattr(self.server, "replace_state", None):
            self.server.objects[path] = b"another writer"
            self.server.replace_state = None
        if path.endswith(("/lock", "/state.json")):
            if path in self.server.objects:
                tag = '"' + hashlib.md5(self.server.objects[path]).hexdigest() + '"'
                if self.headers.get("If-Match") != tag:
                    return self.reply({}, 412)
            elif self.headers.get("If-None-Match") != "*":
                return self.reply({}, 400)
        self.server.objects[path] = data
        self.send_response(200)
        self.send_header("ETag", '"' + hashlib.md5(data).hexdigest() + '"')
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_DELETE(self):
        path = urlsplit(self.path).path
        if path.endswith("/lock") and path in self.server.objects:
            tag = '"' + hashlib.md5(self.server.objects[path]).hexdigest() + '"'
            if self.headers.get("If-Match") != tag:
                return self.reply({}, 412)
        self.server.objects.pop(path, None)
        self.reply({})


class Workflow(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.db = ThreadingHTTPServer(("127.0.0.1", 0), API)
        self.db.credential_requests = None
        self.db.products = {}
        self.db.game_passes = {}
        self.db.objects = {}
        self.db.badges = {}
        self.db.media = {"icon": "assets/old"}
        self.db.image_uploads = 0
        self.db.image_error = None
        self.db.image_status = 200
        self.db.image_operation = "operations/image-op"
        self.db.home_status = 200
        self.db.home_uploads = 0
        self.db.home_thumbnails = []
        self.db.home_active = []
        self.db.product_icon_updates = 0
        self.db.uncertain_badge = False
        self.db.uncertain_upload = False
        self.db.requests_started = 0
        self.db.interrupt = None
        self.db.reject_upload = False
        self.db.pending_op = False
        self.db.poll_unavailable = False
        self.db.expired_operation = False
        self.db.lose_response_for = None
        self.db.hidden_history_place = None
        self.db.hidden_history_reads = 0
        self.db.supersede_on_download = None
        self.db.badge_costs = []
        self.db.uncertain_restart = False
        self.db.uploads = []
        self.db.history = {}
        self.db.live_versions = {}
        self.db.downloads = []
        self.db.deny_history = None
        self.db.confirmations = {}
        self.db.deny_download = None
        self.db.external_change = None
        self.db.verify_gate = None
        self.db.bad_history = False
        self.db.omit_publish_status = False
        self.db.reject_restart = False
        self.tools_env = {}
        self.db.settings = {}
        self.db.place_settings = {}
        self.db.settings_writes = []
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

    def cli(self, *args, code=0, root=None):
        env = {**os.environ, "RIVET_API_KEY": "fixture", "NO_PROXY": "127.0.0.1",
               "AWS_ACCESS_KEY_ID": "fixture", "AWS_SECRET_ACCESS_KEY": "fixture",
               "AWS_REGION": "us-east-1", "AWS_EC2_METADATA_DISABLED": "true",
               "RIVET_TEST_API_URL": f"http://127.0.0.1:{self.db.server_port}", **self.tools_env}
        env = {key: value for key, value in env.items() if value is not None}
        result = subprocess.run([str(BINARY), *args], cwd=root or self.root, env=env,
                                capture_output=True, text=True, timeout=25)
        self.assertEqual(result.returncode, code, (args, result.stdout, result.stderr))
        return result.stdout + result.stderr

    def test_dotenv_loads_nearest_file_and_preserves_shell_key(self):
        # Adoption stops at the undeclared product before any network request.
        self.tools_env.update(RIVET_TEST_API_URL="https://apis.roblox.com", RIVET_API_KEY=None)
        nested = self.root / "nested"
        nested.mkdir()
        args = ("--config", str(self.root / "rivet.json"), "adopt", "product", "undeclared", "1")
        (self.root / ".env").write_text('RIVET_API_KEY="fixture" # local key\n', encoding="utf-8-sig")
        self.assertIn("declare products.undeclared", self.cli(*args, code=1, root=nested))

        (nested / ".env").write_text("RIVET_API_KEY=\n", encoding="utf-8")
        self.assertIn("set RIVET_API_KEY", self.cli(*args, code=1, root=nested))

        self.tools_env["RIVET_API_KEY"] = "shell-fixture"
        self.assertIn("declare products.undeclared", self.cli(*args, code=1, root=nested))

    def test_malformed_dotenv_hides_values(self):
        (self.root / ".env").write_text('RIVET_API_KEY="fixture-secret\n', encoding="utf-8")
        output = self.cli("releases", code=1)
        self.assertIn("could not parse .env", output)
        self.assertNotIn("fixture-secret", output)

    def test_only_shared_deployment_key_is_accepted(self):
        self.config["environments"]["staging"] = self.config["environments"]["dev"]
        self.save()
        # Exercise production key selection. An undeclared product stops adoption before any HTTP request.
        self.tools_env.update(RIVET_TEST_API_URL="https://apis.roblox.com", RIVET_API_KEY=" ",
                              RIVET_API_KEY_DEV="legacy", RIVET_API_KEY_STAGING="legacy",
                              ROBLOX_API_KEY="legacy", RIVET_READ_API_KEY="read-only")
        for selected in ("dev", "staging"):
            args = ("--env", selected, "adopt", "product", "undeclared", "1")
            self.tools_env["RIVET_API_KEY"] = " "
            self.assertIn("set RIVET_API_KEY", self.cli(*args, code=1))
            self.tools_env["RIVET_API_KEY"] = "shared"
            self.assertIn("declare products.undeclared", self.cli(*args, code=1))

    def test_universe_read_credential_routing(self):
        place = UNIVERSE + "/places/201"
        history = "/place-version-history-api/v1/201/history"
        asset = "/assets/v1/assets/201"
        writer = "rivet-local-fixture"
        self.config["settings"] = {"voiceChat": True}
        self.backups()
        self.db.history["201", "1"] = True, b"<roblox!previous"
        self.db.credential_requests = []
        self.tools_env["RIVET_READ_API_KEY"] = "fixture-read-secret"
        self.cli("provision")
        self.cli("deploy")
        requests = self.db.credential_requests
        read_paths = {UNIVERSE, place, history}
        seen = {(method, path) for method, path, _ in requests}
        for path in read_paths:
            self.assertIn(("GET", path), seen)
        for pair in [("PATCH", UNIVERSE), ("POST", PRODUCTS), ("PATCH", asset),
                     ("GET", "/assets/v1/operations/1"), ("GET", PRODUCTS + "/creator"),
                     ("GET", "/asset-delivery-api/v1/assetId/201/version/1"), ("GET", "/cdn/201/1")]:
            self.assertIn(pair, seen)
        for method, path, keys in requests:
            if path.startswith(("/cdn/", "/public/")):
                expected = []
            elif method == "GET" and path in read_paths:
                expected = ["rivet-local-read-fixture"]
            else:
                expected = [writer]
            self.assertEqual(keys, expected, (method, path))

        # A rejected history request must never be retried with the writer key.
        requests.clear()
        self.db.deny_history = "201"
        self.assertIn("403", self.cli("publish", code=1))
        self.assertEqual([keys for _, path, keys in requests if path == history],
                         [["rivet-local-read-fixture"]])
        self.assertEqual(len(self.db.uploads), 1)

        # An unconfigured GitHub secret expands to an empty string.
        requests.clear()
        self.tools_env["RIVET_READ_API_KEY"] = ""
        self.db.deny_history = None
        self.cli("apply")
        self.cli("publish")
        self.assertEqual({path for method, path, _ in requests if method == "GET" and path in read_paths},
                         read_paths)
        self.assertTrue(all(keys == [writer] for _, path, keys in requests
                            if not path.startswith(("/cdn/", "/public/"))))

    def test_external_build_publish_rollback(self):
        self.cli("provision", "--version", "1.4.0")
        module = self.root / "src/shared/deployment.luau"
        self.assertIn('["coins100"] = 8000', module.read_text())
        self.assertIn("src/shared/deployment.luau", (self.root / ".gitignore").read_text())
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.assertIn("--reserve-ids", self.cli("provision", "--reserve-ids", code=2))
        self.assertEqual(len(self.db.products), 1)
        self.assertFalse(self.db.products["8000"]["isForSale"])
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

    def backups(self, multi=False):
        self.config["backup"] = {"beforePublish": True, "directory": "backups"}
        if multi:
            self.config["places"]["world"] = {"file": "world.rbxl"}
            self.config["environments"]["dev"]["places"]["world"] = {"placeId": "202"}
            (self.root / "world.rbxl").write_bytes(b"<roblox!world")
        self.save()
        (self.root / "lobby.rbxlx").write_bytes(b'<roblox version="4"/>')

    def setup_gist(self):
        # Independently cloned runners exchange commits through a real bare Git remote.
        seed = self.root / "seed"
        remote = self.root / "gist.git"
        def git(*args):
            subprocess.run(["git", *map(str,args)], cwd=self.root, check=True, capture_output=True)
        git("init", "-b", "main", seed)
        git("-C", seed, "-c", "user.name=fixture", "-c", "user.email=test@example.invalid",
            "commit", "--allow-empty", "-m", "initialize gist")
        git("clone", "--bare", seed, remote)
        self.tools_env.update(RIVET_TEST_GIST_REMOTE=str(remote), RIVET_GIST_ID="abc123")
        return remote

    def test_clean_runner_gist_backup_and_restore(self):
        remote = self.setup_gist()
        self.config["state"] = {"backend": "gist"}
        self.backups()
        self.db.history["201","1"] = True, b"<roblox!old-studio-publish"
        self.db.history["201","2"] = False, b"<roblox!unpublished"
        self.cli("provision")
        self.cli("publish")
        first = json.loads(self.cli("releases"))["releases"][0]
        manifest = json.loads(next(self.root.glob("backups/**/manifest.json")).read_text())
        prior = manifest["places"]["lobby"]["previous"]
        self.assertEqual(prior["version"], "1")
        self.assertEqual(prior["sha256"], hashlib.sha256(b"<roblox!old-studio-publish").hexdigest())
        self.assertEqual(next(self.root.glob("backups/**/*.rbxl")).read_bytes(), b"<roblox!old-studio-publish")
        runner = self.root / "clean"
        runner.mkdir()
        shutil.copy(self.root / "rivet.json", runner)
        self.cli("generate", root=runner)
        self.assertIn('["coins100"] = 8000', (runner/"src/shared/deployment.luau").read_text())
        self.cli("rollback", first["id"], "--before", root=runner)
        self.cli("rollback", first["id"], root=runner)
        self.assertEqual([b for _,b in self.db.uploads], [b'<roblox version="4"/>', b"<roblox!old-studio-publish", b'<roblox version="4"/>'])
        names = subprocess.check_output(["git","--git-dir",str(remote),"ls-tree","--name-only","HEAD"], text=True)
        self.assertEqual(names.splitlines(), ["state-101.json"])
        self.assertFalse((runner/".rivet").exists())

    def test_preflight_and_first_publish(self):
        self.backups(multi=True)
        self.db.history["202","7"] = True,b"<roblox!B"
        self.db.deny_download = "202"
        self.assertIn("HTTP 403",self.cli("publish",code=1))
        self.assertEqual(self.db.uploads, [])
        self.db.deny_download = None
        self.db.bad_history = True
        self.assertIn("ambiguous",self.cli("publish",code=1))
        self.assertEqual(self.db.uploads, [])
        self.db.bad_history = False
        self.cli("publish")
        r = json.loads(self.cli("releases"))["releases"][0]
        self.assertIsNone(r["before"]["lobby"])
        self.assertFalse((self.root/".rivet/universes/101/objects").exists())
        self.assertIn("lobby has no recorded predecessor",self.cli("rollback",r["id"],"--before",code=1))
        self.assertEqual(len(self.db.uploads),2)
        self.db.deny_download = "202"
        self.assertIn("403",self.cli("rollback",r["id"],code=1))
        self.assertEqual(len(self.db.uploads),2)

    def test_version_only_clean_runner_rollback(self):
        self.setup_gist()
        self.config["state"] = {"backend": "gist"}
        self.save()
        self.db.history["201","4"] = True, b"<roblox!live-studio"
        self.db.history["201","5"] = True, b"<roblox!historical"
        self.db.history["201","6"] = False, b"<roblox!draft"
        self.db.live_versions["201"] = "4"
        build = b"<roblox!new-build"
        (self.root / "lobby.rbxlx").write_bytes(build)
        self.cli("publish")
        release, = json.loads(self.cli("releases"))["releases"]
        self.assertEqual(release["previous_versions"], {"lobby": "4"})
        self.assertEqual(release["versions"], {"lobby": "7"})
        self.assertIsNone(release["before"])
        self.assertEqual(self.db.downloads, [])
        (self.root / "lobby.rbxlx").unlink()
        runner = self.root / "clean"
        runner.mkdir()
        shutil.copy(self.root / "rivet.json", runner)
        self.cli("rollback", release["id"], "--before", root=runner)
        self.cli("rollback", release["id"], root=runner)
        self.assertEqual(self.db.downloads, [("201","4"), ("201","7")])
        self.assertEqual([data for _, data in self.db.uploads], [build, b"<roblox!live-studio", build])
        undo, replay = json.loads(self.cli("releases", root=runner))["releases"][1:]
        self.assertEqual((undo["previous_versions"]["lobby"], undo["versions"]["lobby"]), ("7","8"))
        self.assertEqual((replay["previous_versions"]["lobby"], replay["versions"]["lobby"]), ("8","9"))
        self.assertEqual(list(runner.iterdir()), [runner / "rivet.json"])
        self.assertFalse((self.root / "dist/rivet-backups").exists())

    def test_version_only_multiplace_resume(self):
        self.backups(multi=True)
        self.config.pop("backup")
        self.save()
        self.db.history["201","3"] = True,b"<roblox!prior"
        self.db.deny_history = "202"
        self.assertIn("403", self.cli("publish", code=1))
        self.assertEqual(self.db.uploads, [])
        self.db.deny_history = None
        self.db.fail_place = "202"
        self.cli("publish", code=1)
        pending = json.loads(self.cli("releases"))["active"]
        self.assertEqual(pending["previous_versions"], {"lobby":"3", "world":None})
        self.assertEqual(pending["versions"], {"lobby":"4"})
        (self.root / "lobby.rbxlx").unlink()
        self.cli("publish")
        release, = json.loads(self.cli("releases"))["releases"]
        self.assertEqual(release["previous_versions"], pending["previous_versions"])
        self.assertEqual(release["versions"], {"lobby":"4", "world":"1"})
        self.assertEqual(self.db.downloads, [])
        self.assertIn("world has no recorded predecessor", self.cli("rollback", release["id"], "--before", code=1))
        self.assertEqual(len(self.db.uploads), 3)

    def test_legacy_predecessor_and_missing_history(self):
        self.backups()
        self.db.history["201","2"] = True,b"<roblox!legacy"
        self.cli("publish")
        path = self.root / ".rivet/universes/101/state.json"
        data = json.loads(path.read_text())
        old, = data["releases"]
        data["schema"] = 2
        del old["previous_versions"]
        unknown = dict(old, id="old-no-backup", before=None)
        data["releases"].append(unknown)
        path.write_text(json.dumps(data))
        self.config.pop("backup")
        self.save()
        self.assertIn("no recorded predecessor", self.cli("rollback", unknown["id"], "--before", code=1))
        self.cli("rollback", old["id"], "--before")
        self.assertEqual(json.loads(path.read_text())["schema"], 8)
        self.assertEqual(self.db.uploads[-1], ("201", b"<roblox!legacy"))
        self.db.history["201","2"] = True,b"<roblox!mismatched"
        self.assertIn("digest mismatch", self.cli("rollback", old["id"], "--before", code=1))

    def test_resume_retains_baseline(self):
        self.backups(multi=True)
        self.db.history["201","3"] = True,b"<roblox!A"
        self.db.history["202","4"] = True,b"<roblox!B"
        self.db.fail_place = "202"
        self.cli("publish",code=1)
        (self.root/"lobby.rbxlx").unlink()
        shutil.rmtree(self.root/"backups")
        (self.root/"world.rbxl").write_bytes(b"new build")
        self.assertIn("original build",self.cli("publish",code=1))
        (self.root/"world.rbxl").write_bytes(b"<roblox!world")
        self.cli("publish")
        r = json.loads(self.cli("releases"))["releases"][0]
        self.assertEqual(r["before"]["lobby"]["version"],"3")
        self.assertEqual(next(self.root.glob("backups/**/lobby*.rbxl")).read_bytes(), b"<roblox!A")
        self.assertEqual([p for p,_ in self.db.uploads], ["201","202","202"])

    def test_studio_published_between_uploads(self):
        self.backups(multi=True)
        self.config.pop("backup")
        self.config["settings"] = {"restartAfterPublish": True}
        self.save()
        self.db.history["201", "4"] = True, b"<roblox!prior lobby"
        self.db.external_change = "202","18"
        self.assertIn("world changed",self.cli("publish",code=1))
        self.assertEqual([p for p,_ in self.db.uploads], ["201"])
        self.assertIn("world changed",self.cli("publish",code=1))
        self.assertEqual(len(self.db.uploads),1)
        active = json.loads(self.cli("releases"))["active"]
        state_path = self.root / ".rivet/universes/101/state.json"
        original = state_path.read_bytes()
        report = self.cli("recover")
        self.assertIn("lobby (place 201): published version 5", report)
        self.assertIn("world (place 202): no upload recorded", report)
        self.assertIn("Server restart pending", report)
        self.assertIn(f"recover close {active['id']}", report)
        self.cli("recover", "close", active["id"])
        self.cli("recover", "close", "--apply", "wrong-id", code=1)
        self.assertEqual(state_path.read_bytes(), original)
        self.cli("recover", "close", "--apply", active["id"])
        self.cli("recover", "close", "--apply", active["id"])
        report = json.loads(self.cli("releases"))
        self.assertIsNone(report["active"])
        record, = report["releases"]
        self.assertTrue(record["closed_early"])
        self.assertEqual(record["versions"], {"lobby": "5"})
        self.assertEqual(self.db.restarts, 0)
        self.assertIn("no confirmed publication for world",
                      self.cli("rollback", record["id"], "--place", "world", "--before", code=1))
        self.cli("rollback", record["id"], "--before")
        self.assertEqual(self.db.uploads[-1], ("201", b"<roblox!prior lobby"))
        self.cli("rollback", record["id"])
        self.assertEqual(self.db.uploads[-1], self.db.uploads[0])
        self.cli("publish", "--place", "world")
        world = json.loads(self.cli("releases"))["releases"][-1]
        self.assertEqual(world["previous_versions"]["world"], "18")
        self.assertIsNone(world["before"])

    def test_gist_exclusive_writer(self):
        self.setup_gist()
        self.config["state"] = {"backend":"gist"}
        self.save()
        entered, resume = threading.Event(),threading.Event()
        self.db.verify_gate = entered,resume
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(max_workers=1) as pool:
            run = pool.submit(self.cli,"provision")
            try:
                self.assertTrue(entered.wait(8))
                self.assertIn("locked",self.cli("provision",code=1))
            finally:
                resume.set()
            run.result()
        self.assertEqual(len(self.db.products),1)

    def test_abandoned_gist_lock_owner(self):
        remote = self.setup_gist()
        self.config["state"] = {"backend":"gist"}
        self.save()
        seed = self.root/"seed"
        owner = "82fe3e5a-0cc6-4622-834a-a8ba6f457380"
        (seed/"lock-101.txt").write_text(owner)
        subprocess.run(["git","-C",str(seed),"add","lock-101.txt"],check=True,capture_output=True)
        subprocess.run(["git","-C",str(seed),"-c","user.name=test","-c","user.email=test@example.invalid",
                        "commit","-m","simulate stopped runner"],check=True,capture_output=True)
        subprocess.run(["git","-C",str(seed),"push",str(remote),"HEAD:main"],check=True,capture_output=True)
        def gist_head():
            return subprocess.check_output(["git", "--git-dir", str(remote), "rev-parse", "HEAD"])
        original = gist_head()
        self.assertIn("Nothing needs recovery", self.cli("recover"))
        self.assertEqual(json.loads(self.cli("releases"))["releases"], [])
        self.assertEqual(json.loads(self.cli("discover", "product")), [])
        self.assertEqual(gist_head(), original)
        self.assertIn("create products.coins100", self.cli("plan"))
        self.assertEqual(gist_head(), original)
        self.assertIn(owner,self.cli("generate",code=1))
        self.assertIn("ownership",self.cli("state","unlock-gist","--owner","aaaaaaaa-1111-2222-3333-aaaaaaaaaaaa",code=1))
        self.cli("state","unlock-gist","--owner",owner)
        self.cli("provision")

    def test_legacy_archive_and_history_migration(self):
        self.setup_gist()
        self.cli("provision")
        self.db.history["201","3"] = True,b'<roblox!server-bytes'
        state_dir = self.root/".rivet/universes/101"
        old = b"<roblox!original-bytes"
        digest = hashlib.sha256(old).hexdigest()
        (state_dir/"objects").mkdir()
        (state_dir/"objects"/digest).write_bytes(old)
        state = json.loads((state_dir/"state.json").read_text())
        state["schema"] = 1
        state["releases"] = [{"id":"old","artifacts":{"lobby":{"place_id":"201","sha256":digest,"extension":"rbxl"}},"versions":{"lobby":"3"},"operations":{},"restart":False,"restart_started":False,"rollback_of":None}]
        (state_dir/"state.json").write_text(json.dumps(state))
        (self.root/"s3.json").write_text(json.dumps({**self.config,"state":{"backend":"s3","bucket":"rivet-state","prefix":"old","region":"us-east-1","endpoint":f"http://127.0.0.1:{self.db.server_port}"}}))
        self.cli("state","migrate","--from-config","rivet.json","--to-config","s3.json")
        self.assertEqual(self.db.objects[f"/rivet-state/old/universes/101/objects/{digest}"],old)
        self.db.deny_download = "201"
        self.cli("--config","s3.json","rollback","old")
        self.cli("rollback","old")
        self.assertEqual(self.db.uploads[-1][1],old)
        self.db.deny_download = None
        dest = {**self.config,"state":{"backend":"gist"}}
        (self.root/"to.json").write_text(json.dumps(dest))
        args = ("state","migrate","--from-config","rivet.json","--to-config","to.json")
        self.assertIn("history-only", self.cli(*args,code=1))
        self.cli(*args,"--history-only")
        self.cli(*args,"--history-only")
        self.cli("--config","to.json","rollback","old")
        self.assertEqual(self.db.uploads[-1][1],b"<roblox!server-bytes")
        self.assertEqual((state_dir/"objects"/digest).read_bytes(),old)

    def test_rename_and_sale_drift(self):
        self.assertIn("build_required", self.cli("deploy", code=3))
        self.assertFalse(self.db.uploads)
        self.config["products"]["currency"] = self.config["products"].pop("coins100")
        self.config["products"]["currency"]["movedFrom"] = "coins100"
        del self.config["products"]["currency"]["price"]
        self.save()
        product = self.db.products["8000"]
        product["isForSale"] = True
        product["priceInformation"]["defaultPriceInRobux"] = 70
        self.assertIn("products.currency.isForSale: true -> false", self.cli("plan"))
        self.cli("provision")
        self.assertTrue(product["isForSale"])
        self.assertEqual(product["priceInformation"]["defaultPriceInRobux"], 70)
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertFalse(product["isForSale"])
        self.assertEqual(product["priceInformation"]["defaultPriceInRobux"], 70)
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
        self.cli("provision")
        self.assertEqual(self.db.settings, {"privateServerPriceRobux": 20})
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.assertIn("accept-private-server-price", self.cli("deploy", code=1))
        self.cli("deploy", "--accept-private-server-price")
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
        self.assertIn("--badge-budget", self.cli("provision", code=1))
        self.assertFalse(self.db.badges)
        self.cli("provision", "--badge-budget", "100")
        self.assertIn('["welcome"] = 912', (self.root / "src/shared/deployment.luau").read_text())

    def test_art_moderation(self):
        self.config["places"]["lobby"]["icon"] = "game.png"
        self.save()
        (self.root / "game.png").write_bytes(b"mock image")
        self.cli("provision")
        self.assertEqual(self.db.image_uploads, 0)
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertEqual(self.db.media["icon"], "assets/old")
        self.cli("deploy")
        self.assertEqual(self.db.media["icon"], "assets/403")
        self.assertEqual(self.db.image_uploads, 1)

    def test_apply_without_build_and_skip_unchanged_resources(self):
        self.cli("provision")
        self.config["products"]["newPack"] = {"name": "New Pack", "price": 50}
        self.config["badges"] = {"welcome": {"name": "Welcome"}}
        self.config["gamePasses"] = {"vip": {"name": "VIP"}}
        self.config["listing"] = {"description": "The new description"}
        self.config["settings"] = {"voiceChat": True, "restartAfterPublish": True}
        self.config["backup"] = {"beforePublish": True, "directory": "backups"}
        self.save()
        self.db.deny_history = "201"
        module = self.root / "src/shared/deployment.luau"
        module.unlink()
        self.cli("apply")
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.assertEqual(len(self.db.products), 1)
        self.assertFalse(self.db.badges)
        self.assertFalse(module.exists())
        self.assertTrue(self.db.settings["voiceChatEnabled"])
        self.assertEqual(self.db.place_settings[UNIVERSE + "/places/201"]["description"], "The new description")
        writes = list(self.db.settings_writes)
        state_file = self.root / ".rivet/universes/101/state.json"
        saved = state_file.read_bytes()
        report = self.cli("apply")
        self.assertIn("skip universe: managed fields unchanged", report)
        self.assertEqual(state_file.read_bytes(), saved)
        self.assertEqual(self.db.settings_writes, writes)
        self.db.settings["voiceChatEnabled"] = False
        self.assertIn("live drift", self.cli("apply"))
        self.assertTrue(self.db.settings["voiceChatEnabled"])
        self.assertEqual(len(self.db.products), 1)
        self.assertFalse((self.root / "backups").exists())
        self.assertEqual(self.db.uploads, [])
        self.assertEqual(self.db.restarts, 0)
        self.assertEqual(json.loads(self.cli("releases")), {"active": None, "releases": []})
        self.config["settings"]["privateServerPrice"] = 30
        self.db.settings["privateServerPriceRobux"] = 15
        self.config["places"]["lobby"]["icon"] = "game.png"
        (self.root / "game.png").write_bytes(b"mock icon")
        self.save()
        self.assertIn("accept-private-server-price", self.cli("apply", code=1))
        self.cli("apply", "--accept-private-server-price")
        self.cli("apply")
        self.assertEqual(self.db.settings["privateServerPriceRobux"], 30)
        self.assertEqual(self.db.media["icon"], "assets/403")
        self.assertEqual(self.db.uploads, [])

    def rejected_deploy(self, multi=False):
        self.backups(multi=multi)
        self.config.pop("backup")
        self.config["settings"] = {"restartAfterPublish": True}
        self.save()
        self.cli("provision", "--version", "0.0.0-dev.87+abc")
        self.db.fail_place = "202" if multi else "201"
        self.assertIn("mock terminal failure",
                      self.cli("deploy", "--version", "0.0.0-dev.87+abc", code=1))
        active = json.loads(self.cli("releases"))["active"]
        self.assertTrue(active["upload_rejected"])
        self.assertNotIn("world" if multi else "lobby", active["operations"])
        (self.root / "lobby.rbxlx").write_bytes(b'<roblox version="4">new</roblox>')
        return active

    def test_newer_deploy_supersedes_rejected_version_only(self):
        failed = self.rejected_deploy()
        report = self.cli("recover")
        self.assertIn("rejected the last upload", report)
        self.assertIn("0.0.0-dev.87+abc", report)
        self.cli("provision", "--version", "0.0.0-dev.100+new")
        for version in ("0.0.0-dev.9", "0.0.0-dev.87+different", "broken", None):
            args = ["--version", version] if version else []
            self.cli("deploy", *args, code=1)
            self.assertEqual(json.loads(self.cli("releases"))["active"], failed)
        self.assertEqual(len(self.db.uploads), 1)
        self.cli("deploy", "--version", "0.0.0-dev.100+new")
        state = json.loads(self.cli("releases"))
        self.assertIsNone(state["active"])
        old, new = state["releases"]
        self.assertEqual(old, dict(failed, closed_early=True))
        self.assertEqual(new["deploy_version"], "0.0.0-dev.100+new")
        self.assertEqual(len(self.db.uploads), 2)
        self.assertEqual(self.db.uploads[-1][1], (self.root / "lobby.rbxlx").read_bytes())
        self.assertEqual(self.db.restarts, 1)

    def tracked(self, n=140, *, candidate=False, retry=None, code=1,sha=None):
        version = f"1.0.0-rc.{n}" if candidate else f"0.0.0-dev.{n}+{n:08x}"
        source = {"sha": sha or f"{n:040x}", "run_id": n, "run_attempt": 1,
                  "release_id": n if candidate else None}
        args = ["--env", "staging" if candidate else "dev", "deploy", "--place", "lobby",
                "--version", version, "--upload-source", json.dumps(source)]
        if retry:
            args += ["--retry-upload", retry]
        return self.cli(*args, code=code)

    def age_submission(self, seconds=1):
        path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(path.read_text())
        state["active"]["upload"]["uncertain_since"] = seconds
        path.write_text(json.dumps(state))

    def test_tracked_replacement_shares_limit_across_versions(self):
        self.config["settings"] = {"restartAfterPublish": True}
        self.backups()
        self.cli("provision")
        self.db.history["201", "1325"] = True, b'<roblox version="4">old</roblox>'
        self.db.uncertain_upload = True
        self.assertIn("500", self.tracked())
        status = lambda: json.loads(self.cli("upload-status", "--place", "lobby"))
        first = status()
        self.assertEqual(first["action"], "wait")
        original = first["active"]["id"]
        self.assertIn("waiting", self.tracked(142, retry=original))
        self.age_submission(None)
        self.assertEqual(status()["action"], "observe")
        self.assertEqual(json.loads(self.cli("upload-status", "--place", "lobby", "--observe"))["action"], "wait")
        self.age_submission()
        self.assertEqual(status()["action"], "retry")
        (self.root / "lobby.rbxlx").write_bytes(b"rebuild")
        self.assertIn("exact saved build", self.tracked(retry=original))
        self.assertIn("original source", self.tracked(sha="a"*40, retry=original))
        self.tracked(142, retry=original)
        second = status()
        self.assertEqual(second["action"], "wait")
        self.assertEqual(second["active"]["upload"]["incident"],first["active"]["upload"]["incident"])
        self.assertEqual(second["attempts_left"], 1)
        self.age_submission()
        self.assertIn("does not match", self.tracked(143, retry=original))
        self.tracked(142, retry=second["active"]["id"])
        self.age_submission()
        last = status()
        self.assertEqual(last["action"], "exhausted")
        self.assertIn("limit", self.tracked(144, retry=last["active"]["id"]))
        self.assertEqual(self.db.requests_started, 3)
        self.assertEqual(self.db.restarts, 0)
        self.assertTrue(all(a["closed_early"] for a in json.loads(self.cli("releases"))["releases"]))

    def test_tracked_lost_success_is_reconciled_without_repeating_upload(self):
        self.config["settings"] = {"restartAfterPublish": True}
        self.backups()
        self.cli("provision")
        self.db.lose_response_for = "201"
        self.tracked()
        self.age_submission()
        state = json.loads(self.cli("upload-status", "--place", "lobby"))
        self.assertEqual(state["action"], "resume")
        a = state["active"]
        self.assertIn("changed", self.tracked(142, retry=a["id"]))
        args = ["deploy","--place","lobby","--version",a["deploy_version"],"--resume-upload",a["id"]]
        self.cli(*args)
        self.cli(*args,code=1)
        self.assertEqual(self.db.requests_started, 1)
        self.assertEqual(self.db.restarts, 1)
        self.assertEqual(json.loads(self.cli("upload-status","--place","lobby"))["action"], "idle")
        verify = ["verify-live", "--place", "lobby", "--sha256", a["artifacts"]["lobby"]["sha256"]]
        self.cli(*verify)
        self.db.supersede_on_download = ("201", "1")
        self.assertIn("live place changed", self.cli(*verify, code=1))

    def test_tracked_staging_and_production_boundaries(self):
        self.config["settings"] = {"restartAfterPublish": True}
        self.backups()
        env = self.config["environments"]
        env["production"] = env["staging"] = env["dev"]
        self.save()
        self.cli("--env","staging","provision")
        self.db.uncertain_upload = True
        self.tracked(1,candidate=True)
        a = json.loads(self.cli("releases"))["active"]
        self.age_submission()
        self.assertIn("dev or staging", self.cli("--env","production","deploy","--place","lobby",
            "--version","1.0.0","--upload-source",json.dumps(a["upload"]["source"]),code=1))
        self.db.uncertain_upload = False
        self.tracked(2,candidate=True,retry=a["id"],code=0)
        self.assertEqual(self.db.requests_started, 2)
        self.assertEqual(self.db.restarts, 1)

    def test_interrupted_body_is_never_replayed(self):
        self.cli("provision")
        (self.root / "lobby.rbxlx").write_bytes(b"x" * (8 * 1024 * 1024))
        self.db.interrupt = "reject"
        message = self.cli("deploy", "--version", "1.0.0", code=1)
        self.assertIn("413", message)
        self.assertNotIn("receiver is gone", message)
        self.assertTrue(json.loads(self.cli("releases"))["active"]["upload_rejected"])
        self.assertEqual(self.db.requests_started, 1)
        self.db.interrupt = "drop"
        message = self.cli("deploy", "--version", "1.0.0", code=1)
        self.assertNotIn("receiver is gone", message)
        self.assertEqual(json.loads(self.cli("releases"))["active"]["operations"], {"lobby": "submitting"})
        self.assertEqual(self.db.requests_started, 2)

    def test_rejected_retry_losing_response_blocks_supersession(self):
        self.backups()
        self.cli("provision")
        self.db.reject_upload = True
        self.cli("deploy", "--version", "1.0.0", code=1)
        self.assertTrue(json.loads(self.cli("releases"))["active"]["upload_rejected"])
        self.db.reject_upload = False
        self.db.uncertain_upload = True
        self.cli("deploy", "--version", "1.0.0", code=1)
        uncertain = json.loads(self.cli("releases"))["active"]
        self.assertFalse(uncertain["upload_rejected"])
        self.assertEqual(uncertain["operations"], {"lobby": "submitting"})
        self.cli("deploy", "--version", "2.0.0", code=1)
        self.assertEqual(json.loads(self.cli("releases"))["active"], uncertain)

    def test_legacy_rejection_needs_exact_evidence(self):
        old = self.rejected_deploy()
        path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(path.read_text())
        state["schema"] = 6
        del old["upload_rejected"], old["deploy_version"]
        state["active"] = old
        path.write_text(json.dumps(state))
        self.cli("provision", "--version", "0.0.0-dev.90+new")
        args = ("deploy", "--version", "0.0.0-dev.90+new")
        sha = old["artifacts"]["lobby"]["sha256"]
        for evidence in (None, "0.0.0-dev.87@" + "0"*64, "0.0.0-dev.91@" + sha):
            self.tools_env["RIVET_LEGACY_REJECTED_DEPLOY"] = evidence
            self.cli(*args, code=1)
            self.assertEqual(json.loads(self.cli("releases"))["active"], old)
        self.tools_env["RIVET_LEGACY_REJECTED_DEPLOY"] = "0.0.0-dev.87+abc@" + sha
        self.assertIn("superseding rejected", self.cli(*args))
        self.assertEqual(len(self.db.uploads), 2)
        self.assertEqual(self.db.restarts, 1)

    def test_supersession_preserves_partial_deploys(self):
        old = self.rejected_deploy(multi=True)
        self.assertIn("lobby", old["versions"])
        self.cli("deploy", "--version", "0.0.0-dev.90", code=1)
        self.assertEqual(json.loads(self.cli("releases"))["active"], old)
        self.assertEqual(len(self.db.uploads), 2)
        self.assertEqual(self.db.restarts, 0)

    def test_supersession_preserves_uncertain_deploys(self):
        old = self.rejected_deploy()
        path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(path.read_text())
        for changes in ({"restart_started": True}, {"versions": {"lobby": "3"}},
                        {"operations": {"lobby": "submitting"}},
                        {"operations": {"lobby": "operations/2"}},
                        {"upload_rejected": False}, {"pre_upload_max_versions": {"other": 0}}):
            state["active"] = dict(old, **changes)
            path.write_text(json.dumps(state))
            self.cli("deploy", "--version", "0.0.0-dev.90", code=1)
            self.assertEqual(json.loads(self.cli("releases"))["active"], state["active"])
        self.assertEqual(len(self.db.uploads), 1)
        self.assertEqual(self.db.restarts, 0)

    def test_supersession_rechecks_live_place_and_inputs(self):
        failed = self.rejected_deploy()
        args = ("deploy", "--version", "0.0.0-dev.90")
        self.cli(*args, "--file", "absent.rbxl", code=1)
        self.db.history["201", "8"] = True, b"<roblox!from Studio"
        self.db.live_versions["201"] = "8"
        self.assertIn("lobby changed", self.cli(*args, code=1))
        self.assertEqual(json.loads(self.cli("releases"))["active"], failed)
        self.assertEqual(len(self.db.uploads), 1)
        self.assertEqual(self.db.restarts, 0)

    def test_deploy_skips_unchanged_files_and_reconciles_drift(self):
        self.backups(multi=True)
        self.config["settings"] = {"restartAfterPublish": True, "voiceChat": True}
        self.save()
        self.cli("provision")
        self.cli("deploy")
        initial = json.loads(self.cli("releases"))["releases"]
        self.assertEqual(len(initial), 1)
        self.assertIn("skip lobby", self.cli("plan"))
        self.db.deny_download = "201"
        self.db.settings["voiceChatEnabled"] = False
        self.assertIn("live drift", self.cli("deploy"))
        self.assertTrue(self.db.settings["voiceChatEnabled"])
        self.assertEqual(json.loads(self.cli("releases"))["releases"], initial)
        self.assertEqual(len(self.db.uploads), 2)
        self.assertEqual(self.db.restarts, 1)
        self.assertEqual(len(list(self.root.glob("backups/**/manifest.json"))), 1)

        (self.root / "world.rbxl").write_bytes(b"<roblox!changed-world")
        self.db.fail_place = "202"
        self.cli("deploy", code=1)
        active = json.loads(self.cli("releases"))["active"]
        self.assertEqual(set(active["artifacts"]), {"world"})
        self.assertEqual(active["requested_places"], ["lobby", "world"])
        report = self.cli("--config", "rivet.json", "recover")
        self.assertIn("Original targets: lobby, world", report)
        resume = next(line.split("To continue: ", 1)[1] for line in report.splitlines() if "To continue:" in line)
        self.assertEqual(resume, "rivet --env dev --config 'rivet.json' deploy")
        self.cli("deploy", "--place", "world", code=1)
        self.cli(*shlex.split(resume)[1:])
        self.assertEqual([p for p, _ in self.db.uploads], ["201", "202", "202", "202"])
        self.assertEqual(self.db.restarts, 2)
        partial = json.loads(self.cli("releases"))["releases"][-1]
        self.assertEqual(set(partial["versions"]), {"world"})
        self.assertEqual(set(partial["before"]), {"world"})

        self.db.deny_download = None
        self.cli("rollback", partial["id"], "--before")
        self.assertEqual(self.db.uploads[-1], self.db.uploads[1])
        self.db.history["201", "42"] = True, b"<roblox!Studio"
        self.db.live_versions["201"] = "42"
        self.assertIn("publish place lobby", self.cli("plan"))
        self.cli("deploy", "--place", "lobby")
        self.assertEqual(self.db.uploads[-1], self.db.uploads[0])
        count = len(self.db.uploads)
        self.cli("deploy", "--place", "lobby")
        self.assertEqual(len(self.db.uploads), count)
        self.cli("publish", "--place", "lobby")
        self.assertEqual(len(self.db.uploads), count + 1)

    def test_deploy_validates_before_commerce(self):
        self.backups(multi=True)
        self.config["settings"] = {"voiceChat": True}
        self.save()
        self.assertIn("unknown target place typo", self.cli("deploy", "--place", "typo", code=1))
        self.assertIn("one target place", self.cli("deploy", "--file", "lobby.rbxlx", code=1))
        self.assertIn("expected an rbxl", self.cli("deploy", "--place", "lobby", "--file", "game.txt", code=1))
        self.assertFalse(self.db.products)
        self.cli("provision")
        (self.root / "world.rbxl").unlink()
        self.assertIn("world.rbxl", self.cli("deploy", code=1))
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.assertEqual(self.db.settings, {})
        self.assertEqual(self.db.uploads, [])

    def test_close_resolves_uncertain_and_pending_uploads(self):
        self.backups()
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        release = json.loads(self.cli("releases"))["active"]["id"]
        state_path = self.root / ".rivet/universes/101/state.json"
        original = state_path.read_bytes()
        report = self.cli("--config", "rivet.json", "recover")
        self.assertIn(f"--env dev --config 'rivet.json' recover upload {release} lobby", report)
        self.assertNotIn(f"recover close {release}", report)
        self.assertIn("uncertain upload", self.cli("recover", "close", "--apply", release, code=1))
        self.cli("recover", "upload", release, "lobby", "--operation", "operations/1")
        self.cli("recover", "upload", release, "lobby", "--retry")
        self.cli("recover", "upload", release, "lobby", "--apply", "--retry", "--operation", "operations/1", code=2)
        self.cli("recover", "upload", release, "lobby", "--apply", "--operation", "operations/", code=1)
        self.cli("recover", "upload", "stale-release", "lobby", "--apply", "--retry", code=1)
        self.assertEqual(state_path.read_bytes(), original)
        self.db.pending_op = True
        self.assertIn("still pending", self.cli("recover", "upload", release, "lobby", "--apply", "--operation", "operations/1", code=1))
        self.assertFalse(self.db.confirmations)
        self.assertEqual(state_path.read_bytes(), original)
        (self.root / "lobby.rbxlx").unlink()
        self.db.pending_op = False
        self.cli("recover", "upload", release, "lobby", "--apply", "--operation", "operations/1")
        self.cli("recover", "close", "--apply", release)
        self.assertEqual(len(self.db.uploads), 1)
        self.assertEqual(json.loads(self.cli("releases"))["releases"][0]["versions"], {"lobby": "1"})

    def test_price_controls_product_and_pass_sales(self):
        self.config["products"]["coins100"].pop("price")
        self.config["gamePasses"] = {"vip": {"name": "VIP"}}
        self.save()
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("provision")
        product = self.db.products["8000"]
        game_pass = self.db.game_passes["9000"]
        module = self.root / "src/shared/deployment.luau"

        def check(on_sale):
            self.assertEqual(list(self.db.products), ["8000"])
            self.assertEqual(list(self.db.game_passes), ["9000"])
            for row in (product, game_pass):
                self.assertEqual(row["isForSale"], on_sale)
            self.assertIn('["coins100"] = 8000', module.read_text())
            self.assertIn('["vip"] = 9000', module.read_text())

        self.cli("deploy")
        check(False)
        for price in (30, None, 45):
            previously_on_sale = product["isForSale"]
            for item in (self.config["products"]["coins100"], self.config["gamePasses"]["vip"]):
                if price is None:
                    item.pop("price")
                else:
                    item["price"] = price
            self.save()
            plan = self.cli("plan")
            self.assertIn("products.coins100.isForSale", plan)
            self.assertIn("gamePasses.vip.isForSale", plan)
            self.cli("provision")
            check(previously_on_sale)
            self.cli("deploy")
            check(price is not None)
            for row in (product, game_pass):
                self.assertEqual(row["priceInformation"]["defaultPriceInRobux"], 30 if price is None else price)
            self.assertNotIn("isForSale", self.cli("plan"))

        # Omitting a key stops management. Declaring it again reuses its saved ID.
        self.config.pop("products")
        self.config.pop("gamePasses")
        self.save()
        self.cli("deploy")
        self.assertTrue(product["isForSale"] and game_pass["isForSale"])
        self.assertNotIn('"coins100"', module.read_text())
        self.assertNotIn('"vip"', module.read_text())
        self.config.update(products={"coins100": {"name": "100 Coins"}}, gamePasses={"vip": {"name": "VIP"}})
        self.save()
        self.cli("deploy")
        check(False)

    def test_sale_uses_effective_environment_price(self):
        override = {"name": "100 Coins"}
        self.config["environments"]["dev"]["products"] = {"coins100": override}
        self.save()
        self.cli("provision")
        row = self.db.products["8000"]
        self.assertFalse(row["isForSale"])
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertTrue(row["isForSale"])
        self.assertEqual(row["priceInformation"]["defaultPriceInRobux"], 25)
        override["price"] = None
        self.save()
        self.cli("deploy")
        self.assertFalse(row["isForSale"])
        del override["price"]
        self.save()
        self.cli("deploy")
        self.assertTrue(row["isForSale"])
        self.assertEqual(len(self.db.products), 1)

    def test_removed_sale_flags_fail_before_mutation(self):
        for kind, field in (("products", "retired"), ("products", "onSale"), ("gamePasses", "onSale")):
            item = {"name": "Legacy", "price": 25, field: False}
            self.config.setdefault(kind, {})["legacy"] = item
            self.save()
            self.assertIn(f"unknown field `{field}`", self.cli("provision", code=1))
            del self.config[kind]["legacy"]
        self.assertFalse(self.db.products or self.db.game_passes)

    def test_close_failed_first_upload(self):
        self.backups()
        # Rivet received the operation directly from PATCH before polling failed.
        self.db.poll_unavailable = True
        self.cli("publish", code=1)
        release = json.loads(self.cli("releases"))["active"]["id"]
        self.db.poll_unavailable = False
        self.db.pending_op = True
        self.assertIn("Roblox is still processing", self.cli("recover"))
        self.assertIn("still pending", self.cli("recover", "close", release, "--apply", code=1))
        self.db.pending_op = False
        self.db.fail_place = "201"
        report = self.cli("recover")
        self.assertIn("Roblox confirmed the upload failed", report)
        self.assertIn("rerun to retry", report)
        self.db.fail_place = "201"
        self.cli("recover", "close", "--apply", release)
        self.assertIn("no confirmed place", self.cli("rollback", release, code=1))
        self.assertEqual(len(self.db.uploads), 1)

    def test_hidden_badge_recovery_and_deploy(self):
        self.config["badges"] = {"welcome": {"name": "Welcome", "enabled": True}}
        self.save()
        self.db.uncertain_badge = True
        self.cli("provision", "--badge-budget", "100", code=1)
        self.assertEqual(json.loads(self.cli("discover", "badge")), [])
        state_path = self.root / ".rivet/universes/101/state.json"
        original = state_path.read_bytes()
        report = self.cli("recover")
        self.assertIn("badges.welcome", report)
        self.assertIn("Creator Dashboard", report)
        self.cli("recover", "clear-create", "badge", "welcome", "--checked-dashboard")
        self.assertIn("Creator Dashboard", self.cli("recover", "clear-create", "--apply", "badge", "welcome", "--confirmed-absent", code=1))
        self.assertEqual(state_path.read_bytes(), original)
        self.assertIn("uncertain create", self.cli("plan", code=1))
        # Simulate a confirmed failed creation, then check the operator can resume.
        hidden = self.db.badges.pop("912")
        self.cli("recover", "clear-create", "--apply", "badge", "welcome", "--checked-dashboard")
        self.db.badges["912"] = hidden
        self.db.badges["912"]["awardingUniverse"]["id"] = 102
        self.assertIn("does not belong", self.cli("adopt", "badge", "welcome", "912", code=1))
        self.db.badges["912"]["awardingUniverse"]["id"] = 101
        self.cli("adopt", "badge", "welcome", "912")
        self.assertIn("badges.welcome.enabled", self.cli("plan"))
        self.cli("provision")
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertTrue(self.db.badges["912"]["enabled"])

    def test_uncertain_image_submission_defers_until_recovered(self):
        self.config["places"]["lobby"].update(icon="game.png", gallery=[{"file": "game.png"}])
        self.save()
        data = b"mock image"
        (self.root / "game.png").write_bytes(data)
        key = "image/" + hashlib.sha256(data).hexdigest()
        self.db.image_status = 403
        self.cli("apply", code=1)
        self.assertIn("Nothing needs recovery", self.cli("recover"))
        self.db.image_status = 500
        self.cli("apply", code=1)
        self.assertIn(key, self.cli("recover"))
        self.cli("provision")
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertEqual(len(self.db.uploads), 1)
        self.assertEqual(self.db.image_uploads, 2)
        self.cli("recover", "artwork", key, "--id", "403")
        self.cli("recover", "artwork", key, "--id", "404", "--apply", code=1)
        self.assertIn(key, self.cli("recover"))
        self.cli("recover", "artwork", key, "--id", "403", "--apply")
        self.cli("apply")
        self.assertEqual(self.db.media["icon"], "assets/403")
        self.assertEqual(self.db.image_uploads, 2)
        self.assertIn("Nothing needs recovery", self.cli("recover"))

    def test_unusable_artwork_operation_preserves_submission(self):
        self.config["places"]["lobby"]["icon"] = "game.png"
        self.save()
        (self.root / "game.png").write_bytes(b"new image")
        self.db.image_operation = "operations/"
        self.assertIn("no usable operation ID", self.cli("apply", code=1))
        self.cli("apply")
        self.assertEqual(self.db.image_uploads, 1)
        self.assertIn("Uncertain artwork", self.cli("recover"))

    def test_uncertain_home_submission_requires_confirmation(self):
        data = b"home image"
        (self.root / "home.png").write_bytes(data)
        self.config["listing"] = {"homeThumbnails": [{"file": "home.png"}]}
        self.save()
        self.db.home_status = 500
        key = "home/" + hashlib.sha256(data).hexdigest()
        self.cli("apply", code=1)
        self.assertIn(key, self.cli("apply"))
        self.cli("recover", "artwork", key, "--confirmed-absent")
        self.cli("apply")
        self.assertEqual(self.db.home_uploads, 1)
        self.cli("recover", "artwork", key, "--confirmed-absent", "--apply")
        self.cli("apply", code=1)
        self.assertEqual(self.db.home_uploads, 2)
        self.db.home_thumbnails = [{"homepageThumbnailId": "home-7", "moderationStatus": "Reviewing"}]
        self.cli("recover", "artwork", key, "--id", "home-7", "--apply", code=1)
        self.db.home_thumbnails[0]["moderationStatus"] = "Approved"
        self.cli("recover", "artwork", key, "--id", "home-7", "--apply")
        self.cli("apply")
        self.assertEqual(self.db.home_active, ["home-7"])
        self.assertEqual(self.db.home_uploads, 2)

    def test_remote_catalog_icon_drift_with_unchanged_file(self):
        self.config["products"]["coins100"]["icon"] = "coins.png"
        self.save()
        (self.root / "coins.png").write_bytes(b"product icon")
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("provision")
        self.cli("deploy")
        self.assertEqual(self.db.product_icon_updates, 0)
        self.db.products["8000"]["iconImageAssetId"] = "99999"
        self.assertIn("products.coins100.icon", self.cli("plan"))
        self.cli("deploy")
        self.assertEqual(self.db.products["8000"]["iconImageAssetId"], "10002")
        self.assertNotIn("products.coins100.icon", self.cli("plan"))
        self.cli("deploy")
        self.assertEqual(self.db.product_icon_updates, 1)

    def test_generate_after_adopt_satisfies_build_checkpoint(self):
        self.db.products["9111"] = {"productId": "9111", "name": "100 Coins",
            "priceInformation": {"defaultPriceInRobux": 25}, "isForSale": False}
        self.cli("adopt", "product", "coins100", "9111")
        module = self.root / "src/shared/deployment.luau"
        module.parent.mkdir(parents=True)
        module.write_text("return {}")
        self.cli("generate", code=1)
        state = self.root / ".rivet/universes/101/state.json"
        self.assertTrue(json.loads(state.read_bytes())["needs_codegen"])
        module.unlink()
        self.cli("generate")
        self.assertIn('["coins100"] = 9111', module.read_text())
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertEqual(len(self.db.uploads), 1)

    def test_exact_gitignore_for_environment_and_literal_brackets(self):
        subprocess.run(["git", "init", "--quiet"], cwd=self.root, check=True)
        self.config.pop("products")
        self.config["environments"]["staging"] = self.config["environments"]["dev"]
        for pattern, expected, sibling in [
                ("src/{env}.luau", "src/dev.luau", "src/other.luau"),
                ("src/[generated]/{env}.luau", "src/[generated]/dev.luau", "src/g/dev.luau")]:
            self.config["codegen"] = {"path": pattern}
            self.save()
            for env in ("dev", "staging"):
                self.cli("generate", "--env", env)
            for path, code in [(expected, 0), (expected.replace("dev.", "staging."), 0), (sibling, 1)]:
                result = subprocess.run(["git", "check-ignore", "-q", "--", path], cwd=self.root)
                self.assertEqual(result.returncode, code, path)

    def test_discover_does_not_open_state(self):
        self.config["state"] = {"backend": "gist"}
        self.save()
        self.tools_env.update(RIVET_GIST_ID="", RIVET_GIST_TOKEN="")
        self.assertEqual(json.loads(self.cli("discover", "product")), [])
        self.cli("releases", code=1)

    def test_artwork_retries_retryable_failures(self):
        place = self.config["places"]["lobby"]
        place.update(icon="game.png", gallery=[{"file": "game.png"}])
        self.save()
        (self.root / "game.png").write_bytes(b"mock image")
        self.db.image_error = {"code": 13, "message": "internal error"}
        self.cli("provision")
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("deploy")
        self.assertEqual(self.db.image_uploads, 1)
        self.assertEqual(self.db.media["icon"], "assets/old")
        self.db.image_error = None
        self.cli("plan")
        self.assertEqual(self.db.image_uploads, 1)
        self.cli("deploy")
        self.cli("deploy")
        self.assertEqual(self.db.image_uploads, 2)
        self.assertEqual(self.db.media["icon"], "assets/403")
        (self.root / "game.png").write_bytes(b"bad image")
        self.db.image_error = {"code": 3, "message": "invalid argument"}
        self.cli("deploy")
        self.cli("deploy")
        self.assertEqual(self.db.image_uploads, 3)

    def test_luau_empty_lists_in_overrides_and_includes(self):
        (self.root / "empty.luau").write_text("return {include = {}, places = {lobby = {gallery = {}}}}")
        config = self.root / "game.luau"
        config.write_text("""return {
            schemaVersion = 1, include = {"empty.luau"}, startPlace = "lobby",
            settings = {devices = {"mobile"}},
            listing = {homeThumbnails = {{file = "missing.png"}}, socialLinks = {discord = {title = "Server", uri = "discord"}}},
            environments = {dev = {universeId = "101", places = {lobby = {placeId = "201"}},
                settings = {devices = {}}, listing = {homeThumbnails = {}, socialLinks = {}}}}
        }""")
        self.db.settings.update(mobileEnabled=True, discordSocialLink={"title": "Server", "uri": "discord"})
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.cli("--config", str(config), "deploy", "--file", "lobby.rbxlx")
        self.assertFalse(self.db.settings["mobileEnabled"])
        self.assertIsNone(self.db.settings["discordSocialLink"])
        self.assertEqual(self.db.media["previews"], [])

    def test_init_installs_pinned_editor_assets_and_minimal_starters(self):
        repo = Path(__file__).resolve().parents[1]
        version = self.cli("--version").split()[-1]
        args = ["--env", "production", "--universe-id", "101", "--place-id", "201",
                "--file", "builds/{env}/my place.rbxlx"]
        for ext in ("yaml", "yml", "json", "toml", "luau"):
            with self.subTest(ext=ext):
                folder = self.root / "custom dir" / ext
                config = folder / f"game.{ext}"
                self.cli("--config", config, "init", *args)
                text = config.read_text(encoding="utf-8")
                self.assertNotIn("codegen", text)
                self.assertEqual(text.count("places"), 1)
                file = "config.luau" if ext == "luau" else "rivet.schema.json"
                relative = f"./rivet-editor/v{version}/{file}"
                asset = folder / relative
                self.assertEqual(asset.read_text(encoding="utf-8"),
                                 (repo / "schemas" / f"v{version}" / file).read_text(encoding="utf-8"))
                if ext == "luau":
                    self.assertIn(f'type Config = typeof(require("{relative[:-5]}"))', text)
                elif ext == "json":
                    doc = json.loads(text)
                    self.assertEqual(doc["$schema"], relative)
                    self.assertEqual(doc["environments"]["production"]["places"]["main"],
                                     {"file": args[-1], "placeId": "201"})
                elif ext == "toml":
                    self.assertEqual(text.splitlines()[0], f"#:schema {relative}")
                else:
                    self.assertEqual(text.splitlines()[0], f"# yaml-language-server: $schema={relative}")
                self.cli("--config", config, "--env", "production", "generate")
                self.assertTrue((folder / "src/shared/deployment.luau").is_file())

    def test_init_preserves_existing_config_and_editor_assets(self):
        args = ["--universe-id", "101", "--place-id", "201"]
        folder = self.root / "starter"
        config = folder / "rivet.yaml"
        self.cli("--config", config, "init", *args)
        original = config.read_bytes()
        asset = next((folder / "rivet-editor").glob("*/rivet.schema.json"))
        asset.write_text("user-edited")
        self.cli("--config", config, "init", *args, code=1)
        self.assertEqual(config.read_bytes(), original)
        second = folder / "other.json"
        self.assertIn("differs", self.cli("--config", second, "init", *args, code=1))
        self.assertFalse(second.exists())
        self.assertEqual(asset.read_text(), "user-edited")

    def test_editor_metadata_is_local_to_each_config_fragment(self):
        self.config["$schema"] = "./unavailable-editor-schema.json"
        self.config["include"] = ["shop.json"]
        fragment = {"$schema": "../another/schema.json", "products": self.config.pop("products")}
        (self.root / "shop.json").write_text(json.dumps(fragment))
        self.save()
        self.cli("releases")
        self.config["$schema"] = []
        self.save()
        self.assertIn("$schema", self.cli("releases", code=1))
        self.config.pop("$schema")
        self.config["misspelledProperty"] = True
        self.save()
        self.assertIn("unknown field", self.cli("releases", code=1))

    def test_init_uses_config_path_and_extension(self):
        args = ["--universe-id", "101", "--place-id", "201"]
        for ext in ("json", "toml", "yml", "yaml", "luau"):
            path = f"custom/game.{ext}"
            self.cli("--config", path, "init", *args)
            self.assertTrue((self.root / path).is_file())
            self.cli("--config", path, "releases")
        self.assertTrue((self.root / "custom/.gitignore").is_file())
        self.assertFalse((self.root / ".gitignore").exists())
        self.assertIn("conflicts", self.cli("init", "--config", "other.toml", "--format", "json", *args, code=1))
        self.assertFalse((self.root / "other.toml").exists())
        self.assertFalse((self.root / "rivet.yaml").exists())

    def test_recover_checks_published_bytes_without_writing(self):
        self.backups()
        artifact = (self.root / "lobby.rbxlx").read_bytes()
        self.db.history["201", "4"] = True, artifact  # Same bytes from before the attempt.
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        self.db.downloads.clear()
        state_path = self.root / ".rivet/universes/101/state.json"
        original = state_path.read_bytes()
        self.db.history["201", "5"] = False, artifact
        self.assertIn("No newer published version", self.cli("recover"))
        self.assertEqual(self.db.downloads, [])
        self.db.history["201", "6"] = True, b"<roblox>other publisher</roblox>"
        self.assertIn("none matched", self.cli("recover"))
        self.db.history["201", "7"] = True, artifact
        self.assertIn("v7 matches the release SHA-256 and is live", self.cli("recover"))
        self.db.history["201", "8"] = True, b"<roblox>Studio</roblox>"
        self.db.downloads.clear()
        self.assertIn("v7 matches the release SHA-256 and has since been superseded", self.cli("recover"))
        self.assertEqual(self.db.downloads, [("201", "8"), ("201", "7")])
        self.db.deny_download = "201"
        self.assertIn("Outcome unknown", self.cli("recover"))
        self.db.deny_history = "201"
        self.assertIn("403", self.cli("recover"))
        self.db.deny_history = None
        self.db.bad_history = True
        self.assertIn("ambiguous pagination", self.cli("recover"))
        self.assertEqual(state_path.read_bytes(), original)
        self.assertEqual(len(self.db.uploads), 1)

    def test_ambiguous_history_blocks_all_uploads(self):
        self.backups(multi=True)
        self.db.history["202","4"] = True, b"<roblox!live"
        self.db.history["202","5"] = True, b"<roblox!superseded"
        self.db.live_versions["202"] = "4"
        self.db.omit_publish_status = True
        self.assertIn("no current version", self.cli("publish", code=1))
        self.assertFalse(self.db.uploads)
        self.assertFalse(self.db.downloads)
        self.assertIsNone(json.loads(self.cli("releases"))["active"])

    def test_recovery_excludes_versions_that_predate_submission(self):
        build = b"<roblox!candidate"
        (self.root / "lobby.rbxlx").write_bytes(build)
        self.db.history["201","4"] = True, b"<roblox!live"
        self.db.history["201","5"] = True, build
        self.db.live_versions["201"] = "4"
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        release = json.loads(self.cli("releases"))["active"]
        self.assertEqual(release["previous_versions"]["lobby"], "4")
        self.assertEqual(release["pre_upload_max_versions"]["lobby"], 5)
        self.assertNotIn("Build found", self.cli("recover"))
        self.assertIn("not newer", self.cli("recover", "upload", release["id"], "lobby",
                                            "--version", "5", "--apply", code=1))
        self.db.live_versions["201"] = "5"
        self.cli("publish", code=4)
        self.assertEqual(len(self.db.uploads), 1)
        self.assertFalse(json.loads(self.cli("releases"))["releases"])

    def test_restart_retries_definite_rejection_without_republishing(self):
        self.backups()
        self.config["settings"] = {"restartAfterPublish": True}
        self.save()
        self.db.reject_restart = True
        self.assertIn("403", self.cli("publish", code=1))
        self.assertFalse(json.loads(self.cli("releases"))["active"]["restart_started"])
        self.db.reject_restart = False
        self.cli("publish")
        self.assertEqual((self.db.restarts, len(self.db.uploads)), (1, 1))

    def test_recover_first_publication_and_missing_legacy_baseline(self):
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox/>")
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        self.db.history["201", "1"] = True, b"<roblox/>"
        self.assertIn("v1 matches the release SHA-256", self.cli("recover"))
        state_path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(state_path.read_text())
        del state["active"]["pre_upload_max_versions"]
        state_path.write_text(json.dumps(state))
        self.db.downloads.clear()
        self.assertIn("missing pre-upload version checkpoint", self.cli("recover"))
        self.assertEqual(self.db.downloads, [])
        self.assertEqual(len(self.db.uploads), 1)

    def test_recover_empty_state_and_no_implicit_action(self):
        self.assertIn("Nothing needs recovery", self.cli("recover"))
        self.assertIn("--apply requires a recovery action", self.cli("recover", "--apply", code=1))
        self.assertFalse((self.root / ".rivet").exists())

    def test_recover_retry_and_ack_restart(self):
        self.backups()
        self.config["settings"] = {"restartAfterPublish": True}
        self.save()
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        release = json.loads(self.cli("releases"))["active"]["id"]
        self.cli("recover", "upload", release, "lobby", "--retry", "--apply")
        self.assertEqual(len(self.db.uploads), 1)
        self.db.uncertain_upload = False
        self.db.uncertain_restart = True
        self.cli("publish", code=1)
        self.assertEqual(self.db.restarts, 1)
        state_path = self.root / ".rivet/universes/101/state.json"
        original = state_path.read_bytes()
        self.assertIn(f"recover ack-restart {release}", self.cli("recover"))
        self.cli("recover", "close", release, "--apply", code=1)
        self.cli("recover", "ack-restart", release)
        self.cli("recover", "ack-restart", "stale-release", "--apply", code=1)
        self.assertEqual(state_path.read_bytes(), original)
        self.cli("recover", "ack-restart", release, "--apply")
        self.cli("publish")
        self.assertEqual(self.db.restarts, 1)
        self.assertEqual(len(self.db.uploads), 2)
        self.assertIn("Nothing needs recovery", self.cli("recover"))

    def test_recover_create_checks_for_existing_product(self):
        self.cli("provision")
        state_path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(state_path.read_text())
        state["pending_creates"] = {"products.review": "100 Coins", "gamePasses.vip": "VIP"}
        state_path.write_text(json.dumps(state))
        original = state_path.read_bytes()
        report = self.cli("recover")
        self.assertIn("clear-create product review --confirmed-absent", report)
        self.assertIn("clear-create pass vip --confirmed-absent", report)
        args = ("recover", "clear-create", "product", "review", "--confirmed-absent")
        self.cli(*args)
        self.assertIn("matching item exists", self.cli(*args, "--apply", code=1))
        self.assertEqual(state_path.read_bytes(), original)
        self.db.products.clear()
        self.cli(*args, "--apply")
        self.assertEqual(json.loads(state_path.read_text())["pending_creates"], {"gamePasses.vip": "VIP"})

    def test_recover_rejects_unrelated_operation_and_verifies_history(self):
        self.backups(multi=True)
        self.cli("publish", "--place", "lobby")
        self.cli("publish", "--place", "world")
        build = b"<roblox>candidate B</roblox>"
        (self.root / "lobby.rbxlx").write_bytes(build)
        self.db.uncertain_upload = True
        self.cli("publish", "--place", "lobby", code=1)
        path = self.root / ".rivet/universes/101/state.json"
        original = path.read_bytes()
        release = json.loads(original)["active"]["id"]
        action = ("recover", "upload", release, "lobby")
        self.assertIn("pre-upload version", self.cli(*action, "--operation", "operations/1", "--apply", code=1))
        self.assertIn("asset ID mismatch", self.cli(*action, "--operation", "operations/2", "--apply", code=1))
        self.db.history["201", "2"] = False, build
        self.db.history["201", "3"] = True, b"<roblox>someone else</roblox>"
        self.db.live_versions["201"] = "3"
        self.assertIn("absent from published history", self.cli(*action, "--version", "2", "--apply", code=1))
        self.assertIn("does not match", self.cli(*action, "--version", "3", "--apply", code=1))
        # Even a completed operation for this place with a newer version must match its bytes.
        self.db.confirmations[1] = "3"
        self.assertIn("does not match", self.cli(*action, "--operation", "operations/1", "--apply", code=1))
        self.assertEqual(path.read_bytes(), original)
        self.db.history["201", "4"] = True, build
        self.db.live_versions["201"] = "4"
        report = self.cli("--config", "rivet.json", "recover")
        command = f"rivet --env dev --config 'rivet.json' recover upload {release} lobby --version 4 --apply"
        self.assertIn(command, report)
        self.cli(*action, "--version", "4")
        self.cli(*action, "--version", "4", "--retry", code=2)
        self.cli(*action, "--version", "4", "--operation", "operations/3", code=2)
        # Losing download permission after the preview must leave the checkpoint untouched.
        self.db.deny_download = "201"
        self.assertIn("403", self.cli(*action, "--version", "4", "--apply", code=1))
        self.assertEqual(path.read_bytes(), original)
        self.db.deny_download = None
        self.cli(*shlex.split(command)[1:])
        (self.root / "lobby.rbxlx").unlink()
        self.cli("publish", "--place", "lobby")
        record = json.loads(path.read_bytes())["releases"][-1]
        self.assertEqual(record["versions"], {"lobby": "4"})
        self.assertEqual(record["artifacts"]["lobby"]["sha256"], hashlib.sha256(build).hexdigest())
        self.assertEqual(len(self.db.uploads), 3)

    def check_automatic_resume(self, verb):
        self.backups(multi=True)
        self.config.pop("backup")
        self.config["settings"] = {"restartAfterPublish": True}
        if verb == "deploy":
            self.setup_gist()
            self.config["state"] = {"backend": "gist"}
            self.db.history["201", "8"] = True, b"<roblox!prior"
        self.save()
        if verb == "deploy":
            self.cli("provision")
        lobby = (self.root / "lobby.rbxlx").read_bytes()
        world = (self.root / "world.rbxl").read_bytes()
        self.db.lose_response_for = "201"
        self.cli(verb, code=1)
        active = json.loads(self.cli("releases"))["active"]
        self.assertEqual(active["operations"], {"lobby": "submitting"})
        self.assertEqual(active["versions"], {})
        self.assertEqual(self.db.uploads, [("201", lobby)])
        self.assertEqual(self.db.restarts, 0)
        if verb == "deploy":
            runner = self.root / "clean-runner"
            runner.mkdir()
            shutil.copy(self.root / "rivet.json", runner)
            shutil.copy(self.root / "world.rbxl", runner)
        else:
            runner = self.root
            (runner / "lobby.rbxlx").unlink()
        self.db.hidden_history_place = "201"
        self.db.hidden_history_reads = 1
        self.assertIn("verified lobby live at", self.cli(verb, root=runner))
        final = json.loads(self.cli("releases", root=runner))
        self.assertIsNone(final["active"])
        record, = final["releases"]
        self.assertEqual(record["id"], active["id"])
        self.assertEqual(record["previous_versions"], active["previous_versions"])
        self.assertEqual(record["versions"], {"lobby": "9" if verb == "deploy" else "1", "world": "1"})
        self.assertEqual(self.db.uploads, [("201", lobby), ("202", world)])
        self.assertEqual(self.db.restarts, 1)

    def test_deploy_resumes_lost_upload_from_clean_runner(self):
        self.check_automatic_resume("deploy")

    def test_publish_resumes_lost_upload_and_finishes_remaining_places(self):
        self.check_automatic_resume("publish")

    def test_resume_preserves_uncertain_checkpoint_and_pending_place(self):
        self.backups(multi=True)
        build = (self.root / "lobby.rbxlx").read_bytes()
        self.db.history["201", "5"] = True, build  # Identical bytes before this attempt.
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        path = self.root / ".rivet/universes/101/state.json"
        original = path.read_bytes()
        (self.root / "lobby.rbxlx").unlink()
        self.db.downloads.clear()
        self.db.history["201", "6"] = False, build
        self.assertIn("no newer live publication", self.cli("publish", code=4))
        self.assertEqual(self.db.downloads, [])
        self.db.history["201", "7"] = True, b"<roblox!different publisher"
        self.assertIn("does not match", self.cli("publish", code=4))
        self.db.deny_download = "201"
        self.assertIn("403", self.cli("publish", code=4))
        self.db.deny_download = None
        self.db.bad_history = True
        self.assertIn("ambiguous pagination", self.cli("publish", code=4))
        self.db.bad_history = False
        self.db.history["201", "8"] = True, build
        self.db.supersede_on_download = ("201", "8")
        result = self.cli("publish", code=4)
        self.assertIn("recovery_required", result)
        self.assertIn("superseded v8", result)
        self.assertIn("live on v9", result)
        self.assertEqual(path.read_bytes(), original)
        self.assertEqual(self.db.uploads, [("201", build)])
        self.assertEqual(self.db.restarts, 0)

    def test_expired_operation_with_superseded_build_can_be_resolved_explicitly(self):
        self.backups()
        self.db.expired_operation = True
        self.cli("publish", code=1)
        active = json.loads(self.cli("releases"))["active"]
        self.db.history["201", "1"] = True, self.db.uploads[0][1]
        self.db.history["201", "2"] = True, b"<roblox!Studio"
        self.assertIn("superseded v1", self.cli("publish", code=4))
        action = ("recover", "upload", active["id"], "lobby")
        self.assertIn("--version 1 --apply", self.cli("recover"))
        self.db.expired_operation = False
        self.db.pending_op = True
        self.assertIn("still reports", self.cli(*action, "--retry", "--apply", code=1))
        self.db.expired_operation = True
        self.cli(*action, "--version", "1", "--apply")
        self.cli("recover", "close", active["id"], "--apply")
        self.assertEqual(json.loads(self.cli("releases"))["releases"][0]["versions"], {"lobby": "1"})
        self.assertEqual(len(self.db.uploads), 1)

    def test_resume_verifies_live_bytes_when_saved_operation_expires(self):
        self.backups()
        self.db.expired_operation = True
        self.cli("publish", code=1)
        state = json.loads(self.cli("releases"))["active"]
        self.assertEqual(state["operations"]["lobby"], "operations/1")
        self.db.history["201", "1"] = True, self.db.uploads[0][1]
        self.assertIn("verified lobby live at v1", self.cli("publish"))
        self.assertEqual(len(self.db.uploads), 1)
        self.assertIsNone(json.loads(self.cli("releases"))["active"])

    def test_older_attached_operation_requires_verification_on_resume_and_close(self):
        self.backups()
        self.cli("publish")
        (self.root / "lobby.rbxlx").write_bytes(b"<roblox>B</roblox>")
        self.db.uncertain_upload = True
        self.cli("publish", code=1)
        path = self.root / ".rivet/universes/101/state.json"
        state = json.loads(path.read_bytes())
        state["schema"] = 4
        old = state["active"]
        del old["invocation"]
        old["operations"]["lobby"] = "operations/1"  # Previously attachable, from release A.
        path.write_text(json.dumps(state))
        original = path.read_bytes()
        release = old["id"]
        self.assertIn("resume with rivet publish", self.cli("deploy", code=1))
        self.assertIn("uncertain upload", self.cli("publish", code=4))
        self.assertIn("uncertain upload", self.cli("recover", "close", release, "--apply", code=1))
        report = self.cli("recover")
        self.assertIn(f"recover upload {release} lobby --operation operations/1", report)
        action = ("recover", "upload", release, "lobby", "--apply", "--operation")
        self.assertIn("pre-upload version", self.cli(*action, "operations/1", code=1))
        self.assertEqual(path.read_bytes(), original)
        self.cli(*action, "operations/2")
        self.cli("publish")
        self.assertEqual(json.loads(path.read_bytes())["releases"][-1]["versions"], {"lobby": "2"})
        self.assertEqual(len(self.db.uploads), 2)

    def test_wrong_root_blocks_provision_and_deploy_before_commerce(self):
        self.backups(multi=True)
        self.config["startPlace"] = "world"
        self.save()
        self.assertIn("rootPlace", self.cli("provision", code=1))
        self.assertIn("rootPlace", self.cli("deploy", "--place", "world", code=1))
        self.assertEqual(self.db.products, {})
        self.config["startPlace"] = "lobby"
        self.save()
        self.cli("provision")
        self.config["startPlace"] = "world"
        self.save()
        self.assertIn("rootPlace", self.cli("deploy", "--place", "lobby", code=1))
        self.assertFalse(self.db.products["8000"]["isForSale"])
        self.assertEqual(self.db.settings_writes, [])
        self.assertEqual(self.db.uploads, [])

    def test_moved_uncertain_paid_badge_is_charged_once(self):
        self.config["badges"] = {"welcome": {"name": "Welcome"}}
        self.save()
        self.db.uncertain_badge = True
        self.cli("provision", "--badge-budget", "100", code=1)
        self.config["badges"] = {"joined": {"movedFrom": "welcome", "name": "Joined"}}
        self.save()
        state = self.root / ".rivet/universes/101/state.json"
        original = state.read_bytes()
        self.assertIn("uncertain create", self.cli("plan", code=1))
        self.assertEqual(state.read_bytes(), original)
        self.db.uncertain_badge = False
        self.assertIn("badges.joined", self.cli("provision", "--badge-budget", "100", code=1))
        self.assertEqual(json.loads(state.read_bytes())["pending_creates"], {"badges.joined": "Welcome"})
        self.assertIn("uncertain create", self.cli("provision", "--badge-budget", "100", code=1))
        self.cli("adopt", "badge", "joined", "912")
        self.cli("provision", "--badge-budget", "100")
        self.assertEqual(self.db.badge_costs, [b"100"])
        self.assertIn('["joined"] = 912', (self.root / "src/shared/deployment.luau").read_text())

    def test_reviewed_id_can_be_adopted_immediately_after_uncertain_rename(self):
        self.config["badges"] = {"welcome": {"name": "Welcome"}}
        self.save()
        self.db.uncertain_badge = True
        self.cli("provision", "--badge-budget", "100", code=1)
        self.config["badges"] = {"joined": {"movedFrom": "welcome", "name": "Joined"}}
        self.save()
        self.cli("adopt", "badge", "joined", "912")
        self.cli("provision")
        state = json.loads((self.root / ".rivet/universes/101/state.json").read_bytes())
        self.assertEqual(state["pending_creates"], {})
        self.assertEqual(state["bindings"]["badges"]["joined"]["id"], "912")
        self.assertEqual(self.db.badge_costs, [b"100"])

    def test_resume_requires_originating_command_and_reports_file_override(self):
        self.backups()
        self.config["settings"] = {"voiceChat": True}
        self.save()
        candidate = "release build.rbxl"
        (self.root / candidate).write_bytes(b"<roblox!B")
        self.db.fail_place = "201"
        self.cli("publish", "--place", "lobby", "--file", candidate, code=1)
        path = self.root / ".rivet/universes/101/state.json"
        original = path.read_bytes()
        self.assertIn("resume with rivet publish", self.cli("deploy", "--place", "lobby", "--file", candidate, code=1))
        self.assertEqual(path.read_bytes(), original)
        self.assertEqual(self.db.settings_writes, [])
        self.assertEqual(len(self.db.uploads), 1)
        report = self.cli("recover")
        resume = "rivet --env dev publish --place lobby --file 'release build.rbxl'"
        self.assertIn("To continue: " + resume, report)
        self.cli(*shlex.split(resume)[1:])
        self.assertEqual(self.db.products, {})
        self.assertEqual(self.db.uploads[-1][1], b"<roblox!B")
        self.cli("provision")
        self.db.fail_place = "201"
        self.cli("deploy", code=1)
        self.assertIn("resume with rivet deploy", self.cli("publish", code=1))
        self.cli("deploy")
        self.assertTrue(self.db.settings["voiceChatEnabled"])

    def test_legacy_destination_migration_compares_normalized_records(self):
        self.cli("provision")
        path = self.root / ".rivet/universes/101/state.json"
        old = json.loads(path.read_bytes())
        old["schema"] = 2
        del old["managed_fields"]
        original = json.dumps(old, separators=(",", ":")).encode()
        path.write_bytes(original)
        dest = {"backend": "s3", "bucket": "rivet-state", "prefix": "migrate",
                "endpoint": f"http://127.0.0.1:{self.db.server_port}", "region": "us-east-1"}
        (self.root / "to.json").write_text(json.dumps({**self.config, "state": dest}))
        dest_key = "/rivet-state/migrate/universes/101/state.json"
        self.db.objects[dest_key] = json.dumps(old, sort_keys=True, indent=2).encode()
        cmd = ("state", "migrate", "--from-config", "rivet.json", "--to-config", "to.json")
        self.cli(*cmd)
        self.cli(*cmd)
        self.assertEqual(json.loads(self.db.objects[dest_key])["schema"], 8)
        self.assertEqual(path.read_bytes(), original)
        different = json.dumps({**old, "generated_version": "different"}).encode()
        self.db.objects[dest_key] = different
        self.assertIn("different state", self.cli(*cmd, code=1))
        self.assertEqual(self.db.objects[dest_key], different)
        self.assertEqual(path.read_bytes(), original)

    def test_plan_targets_file_and_settings_only(self):
        self.backups(multi=True)
        self.assertFalse((self.root / ".rivet").exists())
        self.cli("plan")
        self.assertFalse((self.root / ".rivet").exists())
        self.cli("publish", "--place", "lobby")
        self.db.deny_history = "202"
        self.assertIn("skip lobby", self.cli("plan", "--place", "lobby"))
        (self.root / "ci build.rbxl").write_bytes(b"<roblox!B")
        report = self.cli("plan", "--place", "lobby", "--file", "ci build.rbxl")
        self.assertIn("Place builds selected for upload: lobby.", report)
        self.assertIn("Catalog and settings reversions use config changes", report)
        self.assertIn("publish place lobby", report)
        self.assertNotIn("publish place world", report)
        self.assertIn("unknown target place", self.cli("plan", "--place", "typo", code=1))
        self.assertIn("one target place", self.cli("plan", "--file", "ci build.rbxl", code=1))
        self.cli("plan", "--place", "lobby", "--settings-only", code=2)
        self.config["settings"] = {"voiceChat": True}
        self.config["listing"] = {"socialLinks": {}}
        self.config["gamePasses"] = {"vip": {"name": "VIP"}}
        self.db.credential_requests = []
        self.save()
        self.db.deny_history = "201"
        report = self.cli("plan", "--settings-only")
        self.assertIn("voiceChatEnabled", report)
        self.assertIn("clear all experience social links", report)
        self.assertFalse(any(path.startswith((PASSES, PRODUCTS)) for _, path, _ in self.db.credential_requests))
        self.assertNotIn("products.", report)
        self.assertEqual(self.db.settings_writes, [])
        self.assertEqual(len(self.db.uploads), 1)

    def test_readme_quickstart_runs_on_initialized_project(self):
        readme = (Path(__file__).resolve().parents[1] / "README.md").read_text(encoding="utf-8")
        instructions = readme.split("## Release a game", 1)[1].split("Rivet verifies", 1)[0]
        commands = re.findall(r"`rivet ((?:plan|provision|deploy|publish) [^`]+)`", instructions)
        self.assertEqual([cmd.split()[0] for cmd in commands], ["plan", "provision", "deploy", "publish"])
        clean = self.root / "quickstart"
        clean.mkdir()
        self.cli("init", "--format", "yaml", "--env", "production", "--universe-id", "101", "--place-id", "201", root=clean)
        for cmd in commands[:2]:
            self.cli(*shlex.split(cmd), root=clean)
        target = clean / "dist/production/main.rbxl"
        target.parent.mkdir(parents=True)
        target.write_bytes(b"<roblox!externally-built")
        for cmd in commands[2:]:
            self.cli(*shlex.split(cmd), root=clean)
        self.assertEqual(self.db.uploads, [("201", target.read_bytes())] * 2)

    def test_stale_writer_cannot_overwrite_state_or_release_a_new_lock(self):
        self.config["state"] = {"bucket": "rivet-state", "prefix": "test",
            "endpoint": f"http://127.0.0.1:{self.db.server_port}", "region": "us-east-1"}
        self.save()
        lock = "/rivet-state/test/universes/101/lock"
        state = "/rivet-state/test/universes/101/state.json"
        self.db.replace_lock = lock
        self.assertIn("S3 lock owner changed", self.cli("provision", code=1))
        self.assertEqual(self.db.objects, {lock: b"new owner"})
        self.db.objects.pop(lock)
        self.db.replace_state = state
        self.assertIn("saving checkpoint conditionally", self.cli("provision", code=1))
        self.assertEqual(self.db.objects, {state: b"another writer"})

    def test_tracked_known_operation_and_history_fail_closed(self):
        self.backups()
        self.cli("provision")
        self.db.uncertain_upload = True
        self.tracked()
        self.age_submission()
        a = json.loads(self.cli("releases"))["active"]
        self.db.deny_history = "201"
        self.tracked(142, retry=a["id"])
        self.db.deny_history = None
        path = self.root / ".rivet/universes/101/state.json"
        saved = json.loads(path.read_text())
        saved["active"]["operations"]["lobby"] = "operations/1"
        path.write_text(json.dumps(saved))
        self.db.pending_op = True
        self.assertEqual(json.loads(self.cli("upload-status", "--place", "lobby"))["action"], "pending")
        self.tracked(142, retry=a["id"])
        self.assertEqual(self.db.requests_started, 1)

    def test_s3_lock_and_stateless_runner(self):
        self.config["state"] = {"bucket": "rivet-state", "prefix": "test",
            "endpoint": f"http://127.0.0.1:{self.db.server_port}", "region": "us-east-1"}
        self.save()
        lock = "/rivet-state/test/universes/101/lock"
        self.db.objects[lock] = b"another runner"
        self.assertIn("Nothing needs recovery", self.cli("recover"))
        self.assertIn("create products.coins100", self.cli("plan"))
        self.assertEqual(json.loads(self.cli("releases"))["releases"], [])
        self.assertEqual(self.db.objects, {lock: b"another runner"})
        self.assertIn("exclusive S3 state lock", self.cli("provision", code=1))
        self.assertEqual(self.db.objects.pop(lock), b"another runner")
        self.cli("provision")
        generated = self.root / "src/shared/deployment.luau"
        generated.unlink()
        self.cli("generate")
        self.assertIn('["coins100"] = 8000', generated.read_text())
        self.assertNotIn(lock, self.db.objects)
        self.assertFalse((self.root / ".rivet").exists())


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
