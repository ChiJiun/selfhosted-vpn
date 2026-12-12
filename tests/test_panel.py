"""控制面板節點與訂閱產生的單元測試（僅用標準函式庫）。

執行：python3 -m unittest discover -s tests
"""

import base64
import hashlib
import json
import shutil
import ssl
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "panel"))
import server  # noqa: E402


def write_fixture(base: Path) -> None:
    xcfg = json.loads((REPO / "config.example.json").read_text(encoding="utf-8"))
    xcfg["inbounds"][0]["port"] = 8443
    xcfg["inbounds"][0]["settings"]["clients"][0]["id"] = "11111111-1111-1111-1111-111111111111"
    xcfg["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"] = ["aaaa"]
    xcfg["inbounds"][1]["port"] = 8443
    xcfg["inbounds"][1]["settings"]["clients"][0]["auth"] = "xray-hy2-pass"
    (base / "config.json").write_text(json.dumps(xcfg), encoding="utf-8")

    scfg = json.loads((REPO / "singbox.example.json").read_text(encoding="utf-8"))
    scfg["inbounds"][0]["listen_port"] = 9443
    scfg["inbounds"][0]["users"][0]["uuid"] = "22222222-2222-2222-2222-222222222222"
    scfg["inbounds"][1]["listen_port"] = 9443
    scfg["inbounds"][1]["users"][0]["password"] = "sb-hy2-pass"
    scfg["inbounds"][2]["listen_port"] = 9444
    scfg["inbounds"][2]["users"][0]["password"] = "sb-anytls-pass"
    (base / "singbox.json").write_text(json.dumps(scfg), encoding="utf-8")

    nodes = [
        {"id": "tokyo", "name": "Tokyo", "host": "198.51.100.1", "enabled": True},
        {"id": "phoenix", "name": "Phoenix", "host": "198.51.100.2", "enabled": True},
        {"id": "off", "name": "Off", "host": "198.51.100.3", "enabled": False},
        {"id": "placeholder", "name": "Placeholder", "host": "203.0.113.10", "enabled": True},
    ]
    (base / "nodes.json").write_text(json.dumps(nodes), encoding="utf-8")


class FixtureCase(unittest.TestCase):
    """共用的臨時設定與 server 模組路徑替換（本身沒有測試）。"""

    def setUp(self) -> None:
        self.base = Path(tempfile.mkdtemp(prefix="panel-test-"))
        write_fixture(self.base)
        patches = {
            "BASE_DIR": self.base,
            "XRAY_CONFIG": self.base / "config.json",
            "SB_CONFIG": self.base / "singbox.json",
            "XRAY_BIN": self.base / "bin" / "xray",
        }
        for name, value in patches.items():
            p = mock.patch.object(server, name, value)
            p.start()
            self.addCleanup(p.stop)
        self.addCleanup(shutil.rmtree, self.base, True)

    def env(self, **extra: str) -> dict:
        return {"NODE_PREFIX": "SH", "HY2_SNI": "www.bing.com", "PUBLIC_IP": "192.0.2.9", **extra}


class PanelNodesTest(FixtureCase):
    def test_standalone_mode_returns_local_and_remote_nodes(self) -> None:
        nodes = server.parse_nodes(self.env())
        self.assertIsInstance(nodes, list)
        servers = [n["meta"]["server"] for n in nodes]
        # 本機 5 條 + 兩台遠端各 5 條；停用與佔位 host 不列入
        self.assertEqual(len(nodes), 15)
        self.assertEqual(servers.count("192.0.2.9"), 5)
        self.assertEqual(servers.count("198.51.100.1"), 5)
        self.assertEqual(servers.count("198.51.100.2"), 5)
        self.assertNotIn("198.51.100.3", servers)

    def test_controller_mode_lists_only_nodes_json_hosts(self) -> None:
        nodes = server.parse_nodes(self.env(PANEL_MODE="controller"))
        self.assertEqual(len(nodes), 10)
        self.assertNotIn("192.0.2.9", {n["meta"]["server"] for n in nodes})
        for n in nodes:
            self.assertIn(f"@{n['meta']['server']}:", n["uri"])
            self.assertTrue(n["name"].startswith(("Tokyo-", "Phoenix-")))

    def test_clash_failover_prefers_first_host_and_reality(self) -> None:
        nodes = server.parse_nodes(self.env(PANEL_MODE="controller"))
        ordered = [n["name"] for n in server.failover_order(nodes)]
        self.assertEqual(ordered[0], "Tokyo-SH-Xray-Reality")
        self.assertEqual(ordered[1], "Tokyo-SH-SB-Reality")
        self.assertTrue(all(name.startswith("Tokyo-") for name in ordered[:5]))
        self.assertTrue(all(name.startswith("Phoenix-") for name in ordered[5:]))
        yaml = server.render_clash_yaml(nodes)
        self.assertIn("type: fallback", yaml)
        self.assertIn("      - Auto-Failover\n      - Auto-Fastest", yaml)

    def test_subscription_files_render_for_all_nodes(self) -> None:
        nodes = server.parse_nodes(self.env(PANEL_MODE="controller"))
        files = server.render_subscription_files(nodes)
        self.assertEqual(set(files), {"clash.yaml", "singbox.json", "base64.txt"})
        uris = base64.b64decode(files["base64.txt"]).decode().splitlines()
        self.assertEqual(len(uris), 10)
        sb = json.loads(files["singbox.json"])
        tags = {o["tag"] for o in sb["outbounds"]}
        self.assertIn("Phoenix-SH-SB-AnyTLS", tags)

    @unittest.skipUnless(shutil.which("openssl"), "需要 openssl 產生測試憑證")
    def test_hysteria_links_pin_certificate_and_keep_insecure(self) -> None:
        (self.base / "certs").mkdir()
        subprocess.run(
            ["openssl", "req", "-x509", "-nodes", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
             "-keyout", str(self.base / "certs" / "hy2.key"), "-out", str(self.base / "certs" / "hy2.crt"),
             "-subj", "/CN=www.bing.com", "-days", "1"],
            check=True, capture_output=True,
        )
        pem = (self.base / "certs" / "hy2.crt").read_text(encoding="ascii")
        expected = hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest()
        nodes = server.parse_nodes(self.env(PANEL_MODE="controller"))
        hy2 = [n for n in nodes if n["uri"].startswith("hysteria2://")]
        self.assertTrue(hy2)
        for n in hy2:
            self.assertIn(f"insecure=1&pinSHA256={expected}", n["uri"])
        self.assertIn(f"fingerprint: {expected}", server.render_clash_yaml(nodes))

    def test_publish_refuses_unsafe_settings(self) -> None:
        ok, msg = server.publish_subscription(self.env(
            PANEL_MODE="controller", SUB_PUBLISH_NODE="tokyo", SUB_PUBLISH_DIR="/", SUB_TOKEN="x" * 32,
        ))
        self.assertFalse(ok)
        ok, msg = server.publish_subscription(self.env(
            PANEL_MODE="controller", SUB_PUBLISH_NODE="tokyo", SUB_PUBLISH_DIR="/var/www/vpn-sub", SUB_TOKEN="../x",
        ))
        self.assertFalse(ok)
        ok, msg = server.publish_subscription(self.env(
            PANEL_MODE="controller", SUB_PUBLISH_NODE="nope", SUB_PUBLISH_DIR="/var/www/vpn-sub", SUB_TOKEN="x" * 32,
        ))
        self.assertFalse(ok)
        self.assertIn("找不到", msg)


@unittest.skipUnless(shutil.which("bash") and sys.platform != "win32", "需要 Linux bash")
class PublishCleanupTest(FixtureCase):
    def test_publish_only_removes_previous_subscription_dirs(self) -> None:
        pub = self.base / "www" / "vpn-sub"
        (pub / "othersite").mkdir(parents=True)
        (pub / ".ssh").mkdir()
        (pub / "othersite" / "index.html").write_text("keep")
        old = pub / ("o" * 32)
        old.mkdir()
        (old / server.PUBLISH_MARKER).write_text("")
        token = "n" * 32
        with mock.patch.object(server, "ssh_base", lambda entry: ["bash", "-c"]):
            ok, msg = server.publish_subscription(self.env(
                PANEL_MODE="controller", SUB_PUBLISH_NODE="tokyo", SUB_PUBLISH_DIR=str(pub), SUB_TOKEN=token,
            ))
        self.assertTrue(ok, msg)
        self.assertTrue((pub / token / "clash.yaml").is_file())
        self.assertFalse(old.exists())
        self.assertTrue((pub / "othersite" / "index.html").is_file())
        self.assertTrue((pub / ".ssh").is_dir())

    def test_publish_rejects_dot_segments(self) -> None:
        ok, _ = server.publish_subscription(self.env(
            PANEL_MODE="controller", SUB_PUBLISH_NODE="tokyo", SUB_PUBLISH_DIR="/var/../home", SUB_TOKEN="x" * 32,
        ))
        self.assertFalse(ok)


@unittest.skipUnless(shutil.which("bash") and sys.platform != "win32", "需要 Linux bash")
class SyncNodesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.work = Path(tempfile.mkdtemp(prefix="sync-test-"))
        self.addCleanup(shutil.rmtree, self.work, True)
        shutil.copy(REPO / "sync-nodes.sh", self.work / "sync-nodes.sh")
        cert_path = str(self.work / "certs" / "hy2.crt")
        (self.work / "config.json").write_text(json.dumps({"tls": {"certificateFile": cert_path}}))
        (self.work / "singbox.json").write_text(json.dumps({"certificate_path": cert_path}))
        (self.work / "nodes.json").write_text(json.dumps([
            {"id": "a", "host": "198.51.100.1", "remote_dir": "/opt/vpn", "ssh_port": 2222},
        ]))
        self.bin = self.work / "fakebin"
        self.bin.mkdir()
        self.log = self.work / "calls.log"

    def fake(self, name: str, exit_code: int) -> None:
        script = self.bin / name
        script.write_text(
            "#!/usr/bin/env bash\n"
            f'echo "{name} $*" >> "{self.log}"\n'
            'for a in "$@"; do [ -f "$a" ] && case "$a" in *.json) cat "$a" >> "' + str(self.log) + '";; esac; done\n'
            f"exit {exit_code}\n"
        )
        script.chmod(0o755)

    def run_sync(self) -> subprocess.CompletedProcess:
        env = {"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.work)}
        return subprocess.run(["bash", "sync-nodes.sh"], cwd=self.work, env=env, capture_output=True, text=True)

    def test_sync_rewrites_cert_paths_and_uses_scp_capital_p(self) -> None:
        self.fake("scp", 0)
        self.fake("ssh", 0)
        res = self.run_sync()
        self.assertEqual(res.returncode, 0, res.stderr)
        calls = self.log.read_text()
        self.assertIn("/opt/vpn/certs/hy2.crt", calls)
        self.assertNotIn(str(self.work / "certs"), calls)
        self.assertRegex(calls, r"scp .*-P 2222")

    def test_sync_fails_when_a_node_fails(self) -> None:
        self.fake("scp", 0)
        self.fake("ssh", 1)
        res = self.run_sync()
        self.assertNotEqual(res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
