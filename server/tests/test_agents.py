from __future__ import annotations

import base64
import gzip
import hashlib
import json
import secrets
import sqlite3
from collections.abc import Iterator
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

import pytest
from starlette.testclient import TestClient

from relay_hub.agents import plugin_files, repository
from relay_hub.app import create_app
from relay_hub.cli import main
from relay_hub.config import ConfigError, Settings, public_url
from relay_hub.oauth import MAX_PENDING
from relay_hub.store import AGENT_SCHEMA, HEALTH_SCHEMA, SCHEMA, SCHEMA_VERSION, WEB_SCHEMA, CodeKind, Store

from .conftest import MCP_TOKEN, Clock, bearer

PUBLIC = "https://hub.tailnet.ts.net:8443"
REDIRECT = "http://127.0.0.1:43123/callback"
WEB = {"X-Relay-Hub": "web"}
MCP_HEADERS = {"Accept": "application/json, text/event-stream"}
STATUS_CALL = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_sync_status"}}


@pytest.fixture
def settings(tmp_path: Path) -> Settings:
    return Settings(
        database=tmp_path / "hub.sqlite3", mcp_token=MCP_TOKEN, timezone="Europe/Brussels", public_url=PUBLIC
    )


@pytest.fixture
def hub(settings: Settings, store: Store) -> Iterator[TestClient]:
    with TestClient(create_app(settings, store), base_url=PUBLIC) as client:
        yield client


def sign_in_browser(hub: TestClient, store: Store) -> None:
    code, _ = store.create_pairing_code("Laptop", 10, CodeKind.web)
    assert hub.post("/web/api/sign-in", json={"code": code}, headers=WEB).status_code == 201


def register(hub: TestClient, redirect: str = REDIRECT, name: str = "Claude Code (relay-hub)") -> str:
    response = hub.post(
        "/register",
        json={
            "redirect_uris": [redirect],
            "client_name": name,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        },
    )
    assert response.status_code == 201, response.text
    return response.json()["client_id"]


def pkce() -> tuple[str, str]:
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    return verifier, challenge


def start(hub: TestClient, client_id: str, challenge: str, **extra: str) -> str:
    """The agent opens /authorize in the browser, which lands on the approval page."""
    params = {
        "response_type": "code",
        "client_id": client_id,
        "redirect_uri": REDIRECT,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
        "state": "state-1",
        "scope": "relay",
        "resource": f"{PUBLIC}/mcp",
    } | extra
    response = hub.get("/authorize", params=params, follow_redirects=False)
    assert response.status_code == 302, response.text
    location = response.headers["location"]
    assert location.startswith(f"{PUBLIC}/#/connect/")
    return location.rsplit("/", 1)[1]


def decide(hub: TestClient, request_id: str, *, allow: bool = True) -> dict[str, str]:
    response = hub.post(f"/web/api/connect/{request_id}", json={"allow": allow}, headers=WEB)
    assert response.status_code == 200, response.text
    redirect = urlsplit(response.json()["redirect"])
    assert f"{redirect.scheme}://{redirect.netloc}{redirect.path}" == REDIRECT
    return dict(parse_qsl(redirect.query))


def exchange(hub: TestClient, client_id: str, code: str, verifier: str):
    return hub.post(
        "/token",
        data={
            "grant_type": "authorization_code",
            "code": code,
            "redirect_uri": REDIRECT,
            "client_id": client_id,
            "code_verifier": verifier,
        },
    )


def connect(hub: TestClient, store: Store) -> tuple[str, dict]:
    sign_in_browser(hub, store)
    client_id = register(hub)
    verifier, challenge = pkce()
    returned = decide(hub, start(hub, client_id, challenge))
    response = exchange(hub, client_id, returned["code"], verifier)
    assert response.status_code == 200, response.text
    return client_id, response.json()


def call_tool(hub: TestClient, token: str):
    return hub.post("/mcp", json=STATUS_CALL, headers=MCP_HEADERS | bearer(token))


def test_public_url_must_be_the_hubs_https_root() -> None:
    assert public_url("https://hub.tailnet.ts.net:8443/") == PUBLIC
    assert public_url("http://127.0.0.1:8787") == "http://127.0.0.1:8787"
    assert public_url(None) is None
    for wrong in ("http://hub.tailnet.ts.net", "https://hub.tailnet.ts.net/relay", "hub.tailnet.ts.net", "ftp://x"):
        with pytest.raises(ConfigError):
            public_url(wrong)


def test_the_hub_advertises_itself_as_the_authorization_server(hub: TestClient) -> None:
    metadata = hub.get("/.well-known/oauth-authorization-server").json()
    assert metadata["issuer"].rstrip("/") == PUBLIC
    assert metadata["authorization_endpoint"] == f"{PUBLIC}/authorize"
    assert metadata["registration_endpoint"] == f"{PUBLIC}/register"
    assert metadata["code_challenge_methods_supported"] == ["S256"]
    resource = hub.get("/.well-known/oauth-protected-resource/mcp").json()
    assert resource["resource"] == f"{PUBLIC}/mcp"
    challenge = hub.post("/mcp", json=STATUS_CALL, headers=MCP_HEADERS)
    assert challenge.status_code == 401
    assert "/.well-known/oauth-protected-resource/mcp" in challenge.headers["www-authenticate"]


def test_only_apps_on_the_users_own_computer_can_register(hub: TestClient) -> None:
    for redirect in ("https://evil.example/callback", "http://hub.tailnet.ts.net/callback", "myapp://callback"):
        response = hub.post("/register", json={"redirect_uris": [redirect], "client_name": "Agent"})
        assert response.status_code == 400
        assert response.json()["error"] == "invalid_redirect_uri"
    for redirect in ("http://localhost:5555/callback", "http://[::1]:5555/cb", REDIRECT):
        register(hub, redirect)
    # Desktop apps that advertise web or scheme fallbacks alongside loopback keep only loopback redirects.
    mixed = hub.post(
        "/register",
        json={
            "redirect_uris": [
                REDIRECT,
                "https://vscode.dev/redirect",
                "cursor://anysphere.cursor-mcp/oauth/callback",
            ],
            "client_name": "VS Code",
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        },
    )
    assert mixed.status_code == 201
    assert mixed.json()["redirect_uris"] == [REDIRECT]
    _, challenge = pkce()
    refused = hub.get(
        "/authorize",
        params={
            "response_type": "code",
            "client_id": mixed.json()["client_id"],
            "redirect_uri": "https://vscode.dev/redirect",
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        },
        follow_redirects=False,
    )
    assert refused.status_code == 400


def test_an_approved_agent_reads_data_until_it_is_disconnected(hub: TestClient, store: Store) -> None:
    client_id, tokens = connect(hub, store)
    assert tokens["access_token"].startswith("rha_") and tokens["refresh_token"].startswith("rhr_")
    assert tokens["token_type"] == "Bearer" and tokens["expires_in"] == 3600 and tokens["scope"] == "relay"
    status = call_tool(hub, tokens["access_token"])
    assert status.status_code == 200
    assert status.json()["result"]["structuredContent"]["time_zone"] == "Europe/Brussels"
    # Only hashes are stored.
    assert not store.query("SELECT 1 FROM agent_grants WHERE access_hash = ?", [tokens["access_token"]])

    [agent] = hub.get("/web/api/agents").json()["agents"]
    assert agent["name"] == "Claude Code (relay-hub)"
    assert set(agent) == {"id", "name", "created_at", "last_used_at"}
    assert hub.post(f"/web/api/agents/{agent['id']}/revoke", json={}).status_code == 403
    assert hub.post(f"/web/api/agents/{agent['id']}/revoke", json={}, headers=WEB).json() == {"revoked": True}
    assert call_tool(hub, tokens["access_token"]).status_code == 401
    refreshed = hub.post(
        "/token", data={"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"], "client_id": client_id}
    )
    assert refreshed.status_code == 401 and refreshed.json()["error"] == "invalid_grant"
    assert hub.get("/web/api/agents").json()["agents"] == []


def test_refresh_rotates_both_tokens(hub: TestClient, store: Store, clock: Clock) -> None:
    client_id, tokens = connect(hub, store)
    refresh = {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"], "client_id": client_id}
    clock.advance(minutes=61)
    assert call_tool(hub, tokens["access_token"]).status_code == 401
    renewed = hub.post("/token", data=refresh)
    assert renewed.status_code == 200
    new = renewed.json()
    assert new["access_token"] != tokens["access_token"] and new["refresh_token"] != tokens["refresh_token"]
    assert call_tool(hub, new["access_token"]).status_code == 200
    # The old refresh token is spent, and another client cannot use the new one.
    assert hub.post("/token", data=refresh).status_code == 401
    other = register(hub, name="Other")
    stolen = {"grant_type": "refresh_token", "refresh_token": new["refresh_token"], "client_id": other}
    assert hub.post("/token", data=stolen).status_code == 401
    # Unused for 90 days, the agent has to sign in again.
    clock.advance(days=91)
    later = {"grant_type": "refresh_token", "refresh_token": new["refresh_token"], "client_id": client_id}
    assert hub.post("/token", data=later).status_code == 401


def test_approval_needs_the_signed_in_browser(hub: TestClient, store: Store) -> None:
    client_id = register(hub)
    _, challenge = pkce()
    request_id = start(hub, client_id, challenge)
    assert hub.get(f"/web/api/connect/{request_id}").status_code == 401
    assert hub.post(f"/web/api/connect/{request_id}", json={"allow": True}, headers=WEB).status_code == 401
    sign_in_browser(hub, store)
    details = hub.get(f"/web/api/connect/{request_id}").json()
    assert details["name"] == "Claude Code (relay-hub)" and details["returns_to"] == "127.0.0.1:43123"
    # Cross-site pages cannot approve: they cannot send the web UI's header.
    assert hub.post(f"/web/api/connect/{request_id}", json={"allow": True}).status_code == 403
    assert hub.post(f"/web/api/connect/{request_id}", json={"allow": "yes"}, headers=WEB).status_code == 400
    decide(hub, request_id)
    assert hub.get(f"/web/api/connect/{request_id}").status_code == 404
    assert hub.post(f"/web/api/connect/{request_id}", json={"allow": True}, headers=WEB).status_code == 404


def test_unanswered_sign_ins_are_capped(hub: TestClient, store: Store) -> None:
    sign_in_browser(hub, store)
    client_id = register(hub)
    _, challenge = pkce()
    first = start(hub, client_id, challenge)
    for _ in range(MAX_PENDING):
        start(hub, client_id, challenge)
    assert hub.get(f"/web/api/connect/{first}").status_code == 404


def test_denied_agents_get_no_code(hub: TestClient, store: Store) -> None:
    sign_in_browser(hub, store)
    _, challenge = pkce()
    returned = decide(hub, start(hub, register(hub), challenge), allow=False)
    assert returned["error"] == "access_denied" and returned["state"] == "state-1" and "code" not in returned
    assert store.list_agent_grants() == []


def test_codes_are_single_use_and_bound_to_the_verifier(hub: TestClient, store: Store) -> None:
    sign_in_browser(hub, store)
    client_id = register(hub)
    verifier, challenge = pkce()
    code = decide(hub, start(hub, client_id, challenge))["code"]
    assert exchange(hub, client_id, code, "wrong-" + verifier).status_code == 401
    assert exchange(hub, register(hub, name="Other"), code, verifier).status_code == 401
    assert exchange(hub, client_id, code, verifier).status_code == 200
    assert exchange(hub, client_id, code, verifier).status_code == 401


def test_tokens_are_only_issued_for_this_hub(hub: TestClient, store: Store) -> None:
    sign_in_browser(hub, store)
    client_id = register(hub)
    _, challenge = pkce()
    response = hub.get(
        "/authorize",
        params={
            "response_type": "code",
            "client_id": client_id,
            "redirect_uri": REDIRECT,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
            "state": "s",
            "resource": "https://elsewhere.example/mcp",
        },
        follow_redirects=False,
    )
    assert response.status_code == 302
    assert dict(parse_qsl(urlsplit(response.headers["location"]).query))["error"] == "invalid_request"


def test_the_static_token_keeps_working_and_cannot_be_revoked(hub: TestClient, store: Store) -> None:
    assert call_tool(hub, MCP_TOKEN).status_code == 200
    client_id = register(hub)
    # The SDK's revocation form wants client_secret even for public clients; agents send it empty.
    response = hub.post("/revoke", data={"token": MCP_TOKEN, "client_id": client_id, "client_secret": ""})
    assert response.status_code == 200
    assert call_tool(hub, MCP_TOKEN).status_code == 200


def test_agents_can_revoke_their_own_tokens(hub: TestClient, store: Store) -> None:
    client_id, tokens = connect(hub, store)
    revocation = {"token": tokens["refresh_token"], "client_id": client_id, "client_secret": ""}
    assert hub.post("/revoke", data=revocation).status_code == 200
    assert call_tool(hub, tokens["access_token"]).status_code == 401


def test_the_hub_serves_the_plugin_as_a_git_repository(hub: TestClient) -> None:
    refs = hub.get("/agents.git/info/refs", params={"service": "git-upload-pack"})
    assert refs.status_code == 200
    assert refs.headers["content-type"] == "application/x-git-upload-pack-advertisement"
    assert refs.content.startswith(b"001e# service=git-upload-pack\n0000")
    assert b"refs/heads/main" in refs.content
    # Read-only: no pushes.
    assert hub.get("/agents.git/info/refs", params={"service": "git-receive-pack"}).status_code == 403
    assert hub.post("/agents.git/git-receive-pack", content=b"").status_code in {404, 405}
    wrong_type = hub.post("/agents.git/git-upload-pack", content=b"0000", headers={"Content-Type": "text/plain"})
    assert wrong_type.status_code == 415
    bomb = gzip.compress(b"0" * (2 << 20))
    oversized = hub.post(
        "/agents.git/git-upload-pack",
        content=bomb,
        headers={"Content-Type": "application/x-git-upload-pack-request", "Content-Encoding": "gzip"},
    )
    assert oversized.status_code == 400
    landing = hub.get("/agents.git", follow_redirects=False)
    assert landing.status_code == 303 and landing.headers["location"] == "/#/hub/agents"


def pkt(line: bytes) -> bytes:
    return f"{len(line) + 4:04x}".encode() + line


def test_the_plugin_repository_can_be_cloned(hub: TestClient) -> None:
    """A shallow clone as git sends it, plain and gzip-compressed. (git itself is tested against a running hub.)"""
    refs = hub.get("/agents.git/info/refs", params={"service": "git-upload-pack"}).content
    head = next(line for line in refs.split(b"\n") if line.endswith(b" refs/heads/main"))[-56:-16]
    assert head == repository(plugin_files(PUBLIC)).head()
    want = pkt(b"want " + head + b" ofs-delta side-band-64k thin-pack\n")
    body = want + pkt(b"deepen 1\n") + b"0000" + pkt(b"done\n")
    for content, encoding in ((body, {}), (gzip.compress(body), {"Content-Encoding": "gzip"})):
        response = hub.post(
            "/agents.git/git-upload-pack",
            content=content,
            headers={"Content-Type": "application/x-git-upload-pack-request"} | encoding,
        )
        assert response.status_code == 200
        assert response.headers["content-type"] == "application/x-git-upload-pack-result"
        assert b"PACK" in response.content


def test_plugin_files_point_agents_at_this_hub() -> None:
    files = plugin_files(PUBLIC)
    root = "plugins/relay-hub"
    assert json.loads(files[f"{root}/.mcp.json"]) == {
        "mcpServers": {"relay-hub": {"type": "http", "url": f"{PUBLIC}/mcp"}}
    }
    claude = json.loads(files[".claude-plugin/marketplace.json"])
    codex = json.loads(files[".agents/plugins/marketplace.json"])
    assert claude["name"] == codex["name"] == "relay-hub"
    assert claude["plugins"][0]["source"] == codex["plugins"][0]["source"]["path"] == f"./{root}"
    claude_manifest = json.loads(files[f"{root}/.claude-plugin/plugin.json"])
    codex_manifest = json.loads(files[f"{root}/.codex-plugin/plugin.json"])
    assert claude_manifest["version"] == codex_manifest["version"]
    assert codex_manifest["mcpServers"] == "./.mcp.json" and codex_manifest["skills"] == "./skills/"
    skill = files[f"{root}/skills/health/SKILL.md"].decode()
    assert skill.startswith("---\nname: health\ndescription: ")
    # No secret is ever part of the plugin, and the text follows the web UI's wording.
    everything = b"".join(files.values())
    assert MCP_TOKEN.encode() not in everything and b"Bearer" not in everything
    assert b"Apple Health" not in everything
    # The version and the commit follow the content only.
    other = plugin_files("https://other.tailnet.ts.net")
    assert json.loads(other[f"{root}/.claude-plugin/plugin.json"])["version"] != claude_manifest["version"]
    assert repository(files).head() == repository(plugin_files(PUBLIC)).head()


def test_without_a_public_address_agents_use_the_static_token(tmp_path: Path, clock: Clock) -> None:
    settings = Settings(database=tmp_path / "hub.sqlite3", mcp_token=MCP_TOKEN, timezone="Europe/Brussels")
    store = Store(settings.database, now=clock)
    with TestClient(create_app(settings, store), base_url=PUBLIC) as hub:
        assert hub.get("/.well-known/oauth-authorization-server").status_code == 404
        assert hub.get("/agents.git/info/refs", params={"service": "git-upload-pack"}).status_code == 404
        assert call_tool(hub, MCP_TOKEN).status_code == 200
        sign_in_browser(hub, store)
        info = hub.get("/web/api/agents").json()
        assert info["sign_in"] is False and info["marketplace_url"] is None and info["agents"] == []
        assert hub.get("/web/api/connect/anything").status_code == 404


def test_agent_commands_list_and_disconnect(tmp_path, monkeypatch, capsys) -> None:
    monkeypatch.setenv("RELAY_HUB_DATABASE", str(tmp_path / "hub.sqlite3"))
    monkeypatch.setenv("RELAY_HUB_TIMEZONE", "Europe/Brussels")
    monkeypatch.delenv("RELAY_HUB_MCP_TOKEN", raising=False)
    store = Store(tmp_path / "hub.sqlite3")
    grant = store.create_agent_grant("client", "Codex", ["relay"], None)
    assert main(["agents"]) == 0
    assert f"{grant['id']}  Codex" in capsys.readouterr().out
    assert main(["revoke-agent", grant["id"]]) == 0
    assert main(["revoke-agent", grant["id"]]) == 1
    assert main(["agents"]) == 0
    assert grant["id"] not in capsys.readouterr().out.split("Disconnected.")[-1]


def test_existing_database_gains_agent_tables(tmp_path) -> None:
    path = tmp_path / "v3.sqlite3"
    connection = sqlite3.connect(path)
    connection.executescript(f"{SCHEMA} {HEALTH_SCHEMA} {WEB_SCHEMA} PRAGMA user_version = 3;")
    connection.execute(
        "INSERT INTO web_sessions (id, name, token_hash, created_at, last_seen_at, expires_at)"
        " VALUES ('s', 'Laptop', 'h', 'now', 'now', '9999')"
    )
    connection.commit()
    connection.close()
    store = Store(path)
    assert [session["id"] for session in store.list_web_sessions()] == ["s"]
    assert store.query("PRAGMA user_version")[0][0] == SCHEMA_VERSION
    assert store.list_agent_grants() == []
    assert "agent_grants" in AGENT_SCHEMA
