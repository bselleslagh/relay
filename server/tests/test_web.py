from __future__ import annotations

import base64
import json
import sqlite3
from collections.abc import Iterator
from urllib.parse import parse_qs, unquote, urlsplit

import pytest
from starlette.testclient import TestClient

from relay_hub.app import create_app
from relay_hub.cli import main
from relay_hub.config import Settings
from relay_hub.store import HEALTH_SCHEMA, SCHEMA, SCHEMA_VERSION, CodeKind, NotFoundError, Store
from relay_hub.web import COOKIE, TOOLS, load_assets

from .conftest import MCP_TOKEN, Clock, bearer

WEB = {"X-Relay-Hub": "web"}
LUNCH = {"energy_kcal": 610, "protein_g": 42, "carbohydrates_g": 12, "fat_g": 44}


@pytest.fixture
def browser(settings: Settings, store: Store) -> Iterator[TestClient]:
    # __Host- cookies are Secure, so the browser talks HTTPS, as through Tailscale Serve.
    with TestClient(create_app(settings, store), base_url="https://hub.tailnet.ts.net:8443") as client:
        yield client


def web_code(store: Store, name: str = "Laptop") -> str:
    code, _ = store.create_pairing_code(name, 10, CodeKind.web)
    return f"{code[:4]}-{code[4:]}".lower()


def sign_in(browser: TestClient, store: Store) -> None:
    response = browser.post("/web/api/sign-in", json={"code": web_code(store)}, headers=WEB)
    assert response.status_code == 201


def test_page_and_assets_are_served_with_a_strict_policy(browser: TestClient) -> None:
    page = browser.get("/")
    assert page.status_code == 200 and page.headers["content-type"].startswith("text/html")
    policy = page.headers["content-security-policy"]
    assert "script-src 'self'" in policy and "frame-ancestors 'none'" in policy and "unsafe" not in policy
    assert page.headers["x-content-type-options"] == "nosniff"
    script = browser.get("/web/app.js")
    assert script.headers["content-type"].startswith("text/javascript")
    assert browser.get("/web/app.js", headers={"If-None-Match": script.headers["etag"]}).status_code == 304
    for name in ("atmosphere.jpg", "icon.png", "app.css", "manifest.webmanifest"):
        assert browser.get(f"/web/{name}").status_code == 200
    for missing in ("/web/web.py", "/web/..%2Fstore.py", "/web/nothing.js"):
        assert browser.get(missing).status_code == 404


def test_web_ui_text_never_names_apple_health() -> None:
    for name, (body, media_type, _) in load_assets().items():
        if media_type.startswith(("text/", "application/")):
            assert "apple health" not in body.decode().lower(), name


def test_sign_in_sets_a_protected_cookie_and_opens_the_tools(browser: TestClient, store: Store) -> None:
    assert browser.get("/web/api/session").json() == {"signed_in": False}
    response = browser.post("/web/api/sign-in", json={"code": web_code(store, "Ben's laptop")}, headers=WEB)
    assert response.status_code == 201
    assert response.json() | {"version": None} == {
        "signed_in": True,
        "name": "Ben's laptop",
        "time_zone": "Europe/Brussels",
        "version": None,
    }
    cookie = response.headers["set-cookie"].lower()
    assert cookie.startswith(COOKIE.lower() + "=rhw_")
    for flag in ("httponly", "secure", "samesite=strict", "path=/", "max-age=2592000"):
        assert flag in cookie
    assert response.headers["cache-control"] == "no-store"
    session = browser.get("/web/api/session").json()
    assert session["signed_in"] and session["name"] == "Ben's laptop"
    status = browser.post("/web/api/tools/get_sync_status", json={}, headers=WEB)
    assert status.status_code == 200 and status.json()["time_zone"] == "Europe/Brussels"
    # Only the token's hash is stored.
    token = browser.cookies[COOKIE]
    assert not store.query("SELECT 1 FROM web_sessions WHERE token_hash = ?", [token])


def test_codes_work_once_and_only_for_their_own_purpose(browser: TestClient, store: Store) -> None:
    code = web_code(store)
    assert browser.post("/v1/pair", json={"code": code}).status_code == 403
    assert browser.post("/web/api/sign-in", json={"code": code}, headers=WEB).status_code == 201
    assert browser.post("/web/api/sign-in", json={"code": code}, headers=WEB).status_code == 403
    device_code, _ = store.create_pairing_code("iPhone", 10)
    assert browser.post("/web/api/sign-in", json={"code": device_code}, headers=WEB).status_code == 403
    assert browser.post("/v1/pair", json={"code": device_code}).status_code == 201
    assert browser.post("/web/api/sign-in", json={"code": 7}, headers=WEB).status_code == 400


def test_wrong_sign_in_codes_share_the_pairing_rate_limit(browser: TestClient, store: Store) -> None:
    device_code, _ = store.create_pairing_code("iPhone", 10)
    statuses = [
        browser.post("/web/api/sign-in", json={"code": "WRONG-CODE"}, headers=WEB).status_code for _ in range(10)
    ]
    assert statuses[-1] == 429 and set(statuses[:-1]) == {403}
    # Open codes of both kinds were revoked; a new one works at once.
    with pytest.raises(NotFoundError):
        store.redeem_pairing_code(device_code, None)
    sign_in(browser, store)


def test_requests_without_the_web_header_are_refused(browser: TestClient, store: Store) -> None:
    assert browser.post("/web/api/sign-in", json={"code": web_code(store)}).status_code == 403
    sign_in(browser, store)
    assert browser.post("/web/api/tools/get_sync_status", json={}).status_code == 403
    assert browser.post("/web/api/sign-out", json={}).status_code == 403


def test_tools_require_a_web_session(browser: TestClient, store: Store, device_token: str) -> None:
    for headers in ({}, bearer(MCP_TOKEN), bearer(device_token)):
        response = browser.post("/web/api/tools/get_sync_status", json={}, headers=WEB | headers)
        assert response.status_code == 401
    browser.cookies.set(COOKIE, "rhw_forged", domain="hub.tailnet.ts.net")
    assert browser.post("/web/api/tools/get_sync_status", json={}, headers=WEB).status_code == 401


def test_web_session_does_not_open_mcp_or_the_device_api(browser: TestClient, store: Store) -> None:
    sign_in(browser, store)
    assert browser.get("/v1/device").status_code == 401
    assert browser.post("/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).status_code == 401


def test_meals_logged_in_the_browser_join_the_queue(browser: TestClient, store: Store) -> None:
    sign_in(browser, store)
    arguments = LUNCH | {"name": "Chicken salad", "meal_type": "lunch", "idempotency_key": "web-1"}
    logged = browser.post("/web/api/tools/log_meal", json=arguments, headers=WEB).json()
    entry = logged["entry"]
    assert logged["created"] and entry["status"] == "pending" and entry["name"] == "Chicken salad"
    again = browser.post("/web/api/tools/log_meal", json=arguments, headers=WEB).json()
    assert again["entry"]["id"] == entry["id"] and not again["created"]
    assert [item["id"] for item in store.list_writes()] == [entry["id"]]
    cancelled = browser.post("/web/api/tools/cancel_entry", json={"entry_id": entry["id"]}, headers=WEB).json()
    assert cancelled["entry"]["status"] == "cancelled"


def test_tool_errors_are_explained(browser: TestClient, store: Store) -> None:
    sign_in(browser, store)
    invalid = browser.post("/web/api/tools/log_meal", json={"energy_kcal": "lots"}, headers=WEB)
    assert invalid.status_code == 422 and "energy_kcal" in invalid.json()["error"]
    rejected = browser.post("/web/api/tools/log_meal", json=LUNCH | {"meal_type": "brunch"}, headers=WEB)
    assert rejected.status_code == 422
    future = browser.post(
        "/web/api/tools/log_meal", json=LUNCH | {"consumed_at": "2026-10-22T12:00:00+02:00"}, headers=WEB
    )
    assert future.status_code == 400 and "future" in future.json()["error"]
    unknown = browser.post("/web/api/tools/get_samples", json={"type": "nope"}, headers=WEB)
    assert unknown.status_code == 400 and "Unknown data type" in unknown.json()["error"]
    assert browser.post("/web/api/tools/run_shell", json={}, headers=WEB).status_code == 404
    assert browser.post("/web/api/tools/list_recent", json=[1], headers=WEB).status_code == 400


async def test_the_web_ui_may_call_every_mcp_tool(settings: Settings, store: Store) -> None:
    from relay_hub.mcp_server import build_mcp

    assert {tool.name for tool in await build_mcp(store, settings).list_tools()} == TOOLS


def test_sign_out_and_revocation_end_the_session(browser: TestClient, store: Store) -> None:
    sign_in(browser, store)
    response = browser.post("/web/api/sign-out", json={}, headers=WEB)
    assert response.json() == {"signed_in": False} and COOKIE.lower() in response.headers["set-cookie"].lower()
    assert browser.post("/web/api/tools/get_sync_status", json={}, headers=WEB).status_code == 401
    sign_in(browser, store)
    [session] = store.list_web_sessions()
    assert store.revoke_web_session(session["id"]) and not store.revoke_web_session(session["id"])
    assert browser.get("/web/api/session").json() == {"signed_in": False}
    assert len(store.list_web_sessions(include_ended=True)) == 2


def test_sessions_expire_after_a_month_without_use(browser: TestClient, store: Store, clock: Clock) -> None:
    sign_in(browser, store)
    clock.advance(days=29)
    assert browser.get("/web/api/session").json()["signed_in"]
    clock.advance(days=29)
    assert browser.get("/web/api/session").json()["signed_in"]
    clock.advance(days=31)
    assert browser.get("/web/api/session").json() == {"signed_in": False}
    assert store.list_web_sessions() == []


def test_web_login_command_prints_a_sign_in_code(tmp_path, monkeypatch, capsys) -> None:
    monkeypatch.setenv("RELAY_HUB_DATABASE", str(tmp_path / "hub.sqlite3"))
    monkeypatch.setenv("RELAY_HUB_TIMEZONE", "Europe/Brussels")
    monkeypatch.delenv("RELAY_HUB_MCP_TOKEN", raising=False)
    assert main(["web-login", "--name", "Laptop"]) == 0
    code = capsys.readouterr().out.splitlines()[0].removeprefix("Sign-in code: ")
    store = Store(tmp_path / "hub.sqlite3")
    session = store.redeem_web_code(code)
    assert session["name"] == "Laptop"
    assert main(["web-sessions"]) == 0
    assert session["session_id"] in capsys.readouterr().out
    assert main(["revoke-web-session", session["session_id"]]) == 0
    assert main(["revoke-web-session", session["session_id"]]) == 1


def test_existing_database_gains_web_sign_in_and_keeps_devices(tmp_path) -> None:
    path = tmp_path / "v2.sqlite3"
    connection = sqlite3.connect(path)
    connection.executescript(f"{SCHEMA} {HEALTH_SCHEMA} PRAGMA user_version = 2;")
    connection.execute("INSERT INTO devices (id, name, token_hash, created_at) VALUES ('d', 'iPhone', 'h', 'now')")
    connection.execute(
        "INSERT INTO pairing_codes (code_hash, name, created_at, expires_at) VALUES ('c', 'iPhone', 'now', 'later')"
    )
    connection.commit()
    connection.close()
    store = Store(path)
    assert [device["id"] for device in store.list_devices()] == ["d"]
    assert store.query("SELECT kind FROM pairing_codes")[0][0] == "device"
    assert store.query("PRAGMA user_version")[0][0] == SCHEMA_VERSION
    assert store.list_web_sessions() == []


def test_agents_api_builds_mcp_install_links_and_configs_without_exposing_token(tmp_path) -> None:
    public = "https://hub.tailnet.ts.net:8443"
    mcp_url = f"{public}/mcp"
    settings = Settings(
        database=tmp_path / "hub.sqlite3",
        mcp_token=MCP_TOKEN,
        timezone="Europe/Brussels",
        public_url=public,
    )
    store = Store(settings.database)
    with TestClient(create_app(settings, store), base_url=public) as client:
        assert client.get("/web/api/agents").status_code == 401
        sign_in(client, store)
        response = client.get("/web/api/agents")
        assert response.status_code == 200
        assert MCP_TOKEN not in response.text
        info = response.json()

    assert info["sign_in"] is True
    assert info["mcp_url"] == mcp_url
    assert info["marketplace_url"] == f"{public}/agents.git"
    assert info["token_env"] == "RELAY_HUB_MCP_TOKEN"

    install = info["install"]
    cursor_link = urlsplit(install["cursor"]["deeplink"])
    assert (cursor_link.scheme, cursor_link.netloc, cursor_link.path) == (
        "cursor",
        "anysphere.cursor-deeplink",
        "/mcp/install",
    )
    cursor_params = parse_qs(cursor_link.query)
    assert cursor_params["name"] == ["relay-hub"]
    assert json.loads(base64.b64decode(cursor_params["config"][0])) == {"url": mcp_url}
    assert json.loads(install["cursor"]["config"]) == {"mcpServers": {"relay-hub": {"url": mcp_url}}}

    vscode_link = install["vscode"]["deeplink"]
    assert vscode_link.startswith("vscode:mcp/install?")
    assert json.loads(unquote(vscode_link.removeprefix("vscode:mcp/install?"))) == {
        "name": "relay-hub",
        "type": "http",
        "url": mcp_url,
    }
    assert json.loads(install["vscode"]["config"]) == {"servers": {"relay-hub": {"type": "http", "url": mcp_url}}}

    assert install["gemini_cli"]["command"] == f"gemini mcp add --transport http --scope user relay-hub {mcp_url}"
    assert json.loads(install["gemini_cli"]["config"]) == {"mcpServers": {"relay-hub": {"httpUrl": mcp_url}}}
    assert json.loads(install["windsurf"]["config"]) == {"mcpServers": {"relay-hub": {"serverUrl": mcp_url}}}
    assert json.loads(install["claude_desktop"]["config"]) == {
        "mcpServers": {"relay-hub": {"command": "npx", "args": ["-y", "mcp-remote", mcp_url]}}
    }
    assert json.loads(install["mcp_json"]["config"]) == {"mcpServers": {"relay-hub": {"type": "http", "url": mcp_url}}}
    assert json.loads(install["bearer_json"]["config"]) == {
        "mcpServers": {
            "relay-hub": {
                "type": "http",
                "url": mcp_url,
                "headers": {"Authorization": "Bearer ${RELAY_HUB_MCP_TOKEN}"},
            }
        }
    }


def test_agents_api_without_public_url_omits_oauth_install_and_hides_token(browser: TestClient, store: Store) -> None:
    sign_in(browser, store)
    response = browser.get("/web/api/agents")
    assert response.status_code == 200
    assert MCP_TOKEN not in response.text
    info = response.json()
    assert info["sign_in"] is False
    assert info["mcp_url"] is None
    assert info["install"] is None
    assert info["token_env"] == "RELAY_HUB_MCP_TOKEN"
