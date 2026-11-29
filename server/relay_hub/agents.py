"""Coding-agent plugin: a Claude Code and Codex marketplace that the hub serves itself, as a read-only Git repository.

`claude plugin install relay-hub --marketplace <hub>/agents.git` and `codex plugin marketplace add <hub>/agents.git`
clone it over Git's smart HTTP protocol. It holds one plugin with the hub's MCP server (signed in with OAuth, so no
secret is ever part of it) and a skill on using the tools well. The repository is rebuilt in memory at startup with
fixed commit metadata, so it only changes when its content does.
"""

from __future__ import annotations

import base64
import hashlib
import json
import zlib
from importlib import resources
from importlib.resources.abc import Traversable
from io import BytesIO
from typing import Any
from urllib.parse import quote

from dulwich.errors import GitProtocolError
from dulwich.index import commit_tree
from dulwich.objects import Blob, Commit
from dulwich.protocol import ReceivableProtocol
from dulwich.repo import MemoryRepo
from dulwich.server import DictBackend, UploadPackHandler
from fastmcp import FastMCP
from starlette.concurrency import run_in_threadpool
from starlette.requests import Request
from starlette.responses import RedirectResponse, Response

from . import __version__

PLUGIN = "relay-hub"
MARKETPLACE = "relay-hub"
SKILL = "health"
REPOSITORY = "/agents.git"
TOKEN_ENV = "RELAY_HUB_MCP_TOKEN"  # noqa: S105 - environment variable name, never the secret itself
DESCRIPTION = (
    "Ask about your activity, sleep, workouts, body measurements and nutrition, and log meals that Relay saves on "
    "your iPhone. Served by your own Relay Hub."
)
# Fixed metadata keeps the commit id stable across restarts: 2026-01-01T00:00:00Z.
COMMIT_TIME = 1767225600
MAX_REQUEST_BYTES = 1 << 20
NO_CACHE = {"Cache-Control": "no-cache, max-age=0, must-revalidate", "Pragma": "no-cache"}


def _json(value: Any) -> bytes:
    return (json.dumps(value, indent=2) + "\n").encode()


def _pretty(value: Any) -> str:
    return json.dumps(value, indent=2)


def bearer_config(mcp_url: str) -> str:
    """Example mcpServers JSON using an environment-variable placeholder, never the hub's actual token."""
    return _pretty(
        {
            "mcpServers": {
                PLUGIN: {
                    "type": "http",
                    "url": mcp_url,
                    "headers": {"Authorization": f"Bearer ${{{TOKEN_ENV}}}"},
                }
            }
        }
    )


def mcp_install(mcp_url: str) -> dict[str, Any]:
    """One-click deep links and ready-to-copy configurations for MCP apps connecting to mcp_url."""
    cursor_server = {"url": mcp_url}
    cursor_b64 = base64.b64encode(json.dumps(cursor_server, separators=(",", ":")).encode()).decode()
    vscode_payload = json.dumps({"name": PLUGIN, "type": "http", "url": mcp_url}, separators=(",", ":"))
    return {
        "cursor": {
            "deeplink": (
                f"cursor://anysphere.cursor-deeplink/mcp/install"
                f"?name={quote(PLUGIN, safe='')}&config={quote(cursor_b64, safe='')}"
            ),
            "config": _pretty({"mcpServers": {PLUGIN: cursor_server}}),
        },
        "vscode": {
            "deeplink": f"vscode:mcp/install?{quote(vscode_payload, safe='')}",
            "config": _pretty({"servers": {PLUGIN: {"type": "http", "url": mcp_url}}}),
        },
        "gemini_cli": {
            "command": f"gemini mcp add --transport http --scope user {PLUGIN} {mcp_url}",
            "config": _pretty({"mcpServers": {PLUGIN: {"httpUrl": mcp_url}}}),
        },
        "windsurf": {
            "config": _pretty({"mcpServers": {PLUGIN: {"serverUrl": mcp_url}}}),
        },
        "claude_desktop": {
            "config": _pretty({"mcpServers": {PLUGIN: {"command": "npx", "args": ["-y", "mcp-remote", mcp_url]}}}),
        },
        "mcp_json": {
            "config": _pretty({"mcpServers": {PLUGIN: {"type": "http", "url": mcp_url}}}),
        },
        "bearer_json": {
            "config": bearer_config(mcp_url),
        },
    }


def _walk(folder: Traversable, prefix: str) -> dict[str, bytes]:
    files = {}
    for item in folder.iterdir():
        path = f"{prefix}/{item.name}"
        files |= _walk(item, path) if item.is_dir() else {path: item.read_bytes()}
    return files


def plugin_files(public_url: str) -> dict[str, bytes]:
    """Every file in the marketplace repository, by path."""
    package = resources.files(__package__)
    root = f"plugins/{PLUGIN}"
    content = _walk(package / "plugin", root) | {
        f"{root}/assets/icon.png": (package / "web" / "icon.png").read_bytes(),
        f"{root}/.mcp.json": _json({"mcpServers": {PLUGIN: {"type": "http", "url": f"{public_url}/mcp"}}}),
    }
    # The version follows the content, so agents pick up a changed skill or address when they update.
    digest = hashlib.sha256(b"".join(path.encode() + data for path, data in sorted(content.items()))).hexdigest()
    version = f"{__version__}+{digest[:10]}"
    author = {"name": "Relay Hub"}
    homepage = f"{public_url}/#/hub/agents"
    return content | {
        ".claude-plugin/marketplace.json": _json(
            {
                "name": MARKETPLACE,
                "description": "Plugins served by your own Relay Hub.",
                "owner": author,
                "plugins": [{"name": PLUGIN, "source": f"./{root}", "description": DESCRIPTION}],
            }
        ),
        ".agents/plugins/marketplace.json": _json(
            {
                "name": MARKETPLACE,
                "interface": {"displayName": "Relay Hub"},
                "plugins": [
                    {
                        "name": PLUGIN,
                        "source": {"source": "local", "path": f"./{root}"},
                        "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                        "category": "Productivity",
                    }
                ],
            }
        ),
        f"{root}/.claude-plugin/plugin.json": _json(
            {
                "name": PLUGIN,
                "displayName": "Relay Hub",
                "version": version,
                "description": DESCRIPTION,
                "author": author,
                "homepage": homepage,
            }
        ),
        f"{root}/.codex-plugin/plugin.json": _json(
            {
                "name": PLUGIN,
                "version": version,
                "description": DESCRIPTION,
                "author": author,
                "homepage": homepage,
                "skills": "./skills/",
                "mcpServers": "./.mcp.json",
                "interface": {
                    "displayName": "Relay Hub",
                    "shortDescription": "Your health data and meal logging",
                    "longDescription": DESCRIPTION,
                    "developerName": "Relay Hub",
                    "category": "Productivity",
                    "websiteURL": homepage,
                    "brandColor": "#87E8C2",
                    "composerIcon": "./assets/icon.png",
                    "logo": "./assets/icon.png",
                },
            }
        ),
    }


def repository(files: dict[str, bytes]) -> MemoryRepo:
    repo = MemoryRepo()
    entries = []
    for path, data in sorted(files.items()):
        blob = Blob.from_string(data)
        repo.object_store.add_object(blob)
        entries.append((path.encode(), blob.id, 0o100644))
    commit = Commit()
    commit.tree = commit_tree(repo.object_store, entries)
    commit.author = commit.committer = b"Relay Hub <relay-hub@localhost>"
    commit.author_time = commit.commit_time = COMMIT_TIME
    commit.author_timezone = commit.commit_timezone = 0
    commit.message = b"Relay Hub plugins\n"
    repo.object_store.add_object(commit)
    repo.refs[b"refs/heads/main"] = commit.id
    repo.refs.set_symbolic_ref(b"HEAD", b"refs/heads/main")
    return repo


def _inflate(body: bytes) -> bytes:
    """Git compresses large requests. Refuse anything that inflates past the limit."""
    inflater = zlib.decompressobj(zlib.MAX_WBITS | 16)
    data = inflater.decompress(body, MAX_REQUEST_BYTES + 1)
    if len(data) > MAX_REQUEST_BYTES or inflater.unconsumed_tail:
        raise ValueError("Request is too large")
    return data


def register_agent_routes(mcp: FastMCP, public_url: str) -> None:
    backend = DictBackend({REPOSITORY.encode(): repository(plugin_files(public_url))})

    def serve(request_body: bytes, *, advertise: bool) -> bytes:
        output = BytesIO()
        proto = ReceivableProtocol(BytesIO(request_body).read, output.write)
        handler = UploadPackHandler(backend, [REPOSITORY.encode()], proto, stateless_rpc=True, advertise_refs=advertise)
        if advertise:
            proto.write_pkt_line(b"# service=git-upload-pack\n")
            proto.write_pkt_line(None)
        handler.handle()
        return output.getvalue()

    @mcp.custom_route(REPOSITORY, methods=["GET"], include_in_schema=False)
    async def landing(request: Request) -> Response:
        # Someone opened the clone address in a browser: show the install page instead.
        return RedirectResponse("/#/hub/agents", status_code=303)

    @mcp.custom_route(f"{REPOSITORY}/info/refs", methods=["GET"], include_in_schema=False)
    async def refs(request: Request) -> Response:
        if request.query_params.get("service") != "git-upload-pack":
            return Response("Clone this repository with git.", status_code=403, media_type="text/plain")
        body = await run_in_threadpool(serve, b"", advertise=True)
        return Response(body, media_type="application/x-git-upload-pack-advertisement", headers=NO_CACHE)

    @mcp.custom_route(f"{REPOSITORY}/git-upload-pack", methods=["POST"], include_in_schema=False)
    async def upload_pack(request: Request) -> Response:
        if request.headers.get("content-type") != "application/x-git-upload-pack-request":
            return Response("Expected a git upload-pack request.", status_code=415, media_type="text/plain")
        body = bytearray()
        async for chunk in request.stream():
            body.extend(chunk)
            if len(body) > MAX_REQUEST_BYTES:
                return Response("Request is too large.", status_code=413, media_type="text/plain")
        try:
            data = _inflate(bytes(body)) if request.headers.get("content-encoding") == "gzip" else bytes(body)
        except (ValueError, zlib.error):
            return Response("Request is too large or corrupt.", status_code=400, media_type="text/plain")
        try:
            result = await run_in_threadpool(serve, data, advertise=False)
        except GitProtocolError as exc:
            return Response(f"Git request refused: {exc}", status_code=400, media_type="text/plain")
        return Response(result, media_type="application/x-git-upload-pack-result", headers=NO_CACHE)
