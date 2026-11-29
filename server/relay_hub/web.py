"""Web UI: a private dashboard for the data Relay uploaded, signed in with a one-time code.

The browser calls the same tools as an MCP client, so the web UI and an assistant always see the same numbers and
meals logged in either place follow the same rules. It is also where the user connects MCP apps, approves their OAuth
sign-in, and disconnects them.
"""

from __future__ import annotations

import hashlib
from importlib import resources
from typing import Any

from fastmcp import FastMCP
from fastmcp.exceptions import NotFoundError as UnknownToolError
from fastmcp.exceptions import ToolError, ValidationError
from pydantic import ValidationError as ArgumentsError
from starlette.concurrency import run_in_threadpool
from starlette.requests import Request
from starlette.responses import JSONResponse, Response

from . import __version__
from .agents import MARKETPLACE, PLUGIN, REPOSITORY, TOKEN_ENV, mcp_install
from .config import Settings
from .device_api import read_json
from .oauth import HubAuth
from .store import WEB_SESSION_IDLE, NotFoundError, RateLimitedError, Store

# __Host- cookies are only accepted over HTTPS (or localhost), for this exact host and path.
COOKIE = "__Host-relay-hub"
# Cross-site pages cannot send a custom header without a CORS preflight, which the hub never grants.
CSRF_HEADER = "x-relay-hub"
# The web UI may call exactly these tools: everything an MCP client can do.
TOOLS = frozenset(
    {
        "list_data_types",
        "get_daily_summary",
        "get_samples",
        "get_sleep",
        "get_workouts",
        "get_nutrition_totals",
        "list_food_log",
        "get_sync_status",
        "log_meal",
        "list_pending",
        "list_recent",
        "cancel_entry",
    }
)
TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".webmanifest": "application/manifest+json",
    ".png": "image/png",
    ".jpg": "image/jpeg",
}
PAGE_HEADERS = {
    "Content-Security-Policy": "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self';"
    " connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "Cross-Origin-Opener-Policy": "same-origin",
    "X-Frame-Options": "DENY",
}
NO_STORE = {"Cache-Control": "no-store"} | PAGE_HEADERS


def load_assets() -> dict[str, tuple[bytes, str, str]]:
    """Every file shipped in relay_hub/web, by name: body, content type and ETag. Nothing else is ever served."""
    assets = {}
    for item in (resources.files(__package__) / "web").iterdir():
        suffix = "." + item.name.rsplit(".", 1)[-1]
        if item.is_file() and suffix in TYPES:
            body = item.read_bytes()
            assets[item.name] = (body, TYPES[suffix], '"' + hashlib.sha256(body).hexdigest()[:16] + '"')
    return assets


def failure(status: int, message: str) -> JSONResponse:
    return JSONResponse({"error": message}, status_code=status, headers=NO_STORE)


def explain(exc: ValidationError) -> str:
    cause = exc.__cause__
    if isinstance(cause, ArgumentsError):
        return "; ".join(
            f"{'.'.join(str(part) for part in problem['loc'])}: {problem['msg']}"
            for problem in cause.errors(include_url=False, include_input=False)
        )
    return "Check the values and try again."


def register_web_routes(mcp: FastMCP, store: Store, settings: Settings) -> None:
    assets = load_assets()
    oauth = mcp.auth if isinstance(mcp.auth, HubAuth) else None

    def asset(request: Request, name: str) -> Response:
        if name not in assets:
            return Response("Not found", status_code=404, media_type="text/plain")
        body, media_type, etag = assets[name]
        # Revalidate every time: a new hub version must never run against cached scripts.
        headers = PAGE_HEADERS | {"ETag": etag, "Cache-Control": "no-cache"}
        if request.headers.get("if-none-match") == etag:
            return Response(status_code=304, headers=headers)
        return Response(body, media_type=media_type, headers=headers)

    async def session_for(request: Request) -> dict[str, Any] | None:
        token = request.cookies.get(COOKIE)
        return await run_in_threadpool(store.authenticate_web_session, token) if token else None

    def remember(response: Response, token: str) -> None:
        response.set_cookie(
            COOKIE,
            token,
            max_age=int(WEB_SESSION_IDLE.total_seconds()),
            path="/",
            secure=True,
            httponly=True,
            samesite="strict",
        )

    def refuse_cross_site(request: Request) -> Response | None:
        if request.headers.get(CSRF_HEADER) != "web":
            return failure(403, "Use the Relay Hub web page.")
        return None

    @mcp.custom_route("/", methods=["GET"], include_in_schema=False)
    async def index(request: Request) -> Response:
        return asset(request, "index.html")

    @mcp.custom_route("/web/{name}", methods=["GET"], include_in_schema=False)
    async def static(request: Request) -> Response:
        return asset(request, request.path_params["name"])

    @mcp.custom_route("/web/api/session", methods=["GET"], include_in_schema=False)
    async def current_session(request: Request) -> Response:
        session = await session_for(request)
        if session is None:
            return JSONResponse({"signed_in": False}, headers=NO_STORE)
        response = JSONResponse(
            {"signed_in": True, "name": session["name"], "time_zone": settings.timezone, "version": __version__},
            headers=NO_STORE,
        )
        # The session slides with use, so the cookie does too.
        remember(response, request.cookies[COOKIE])
        return response

    @mcp.custom_route("/web/api/sign-in", methods=["POST"], include_in_schema=False)
    async def sign_in(request: Request) -> Response:
        if refused := refuse_cross_site(request):
            return refused
        try:
            body = await read_json(request)
        except ValueError as exc:
            return failure(400, str(exc))
        code = body.get("code") if isinstance(body, dict) else None
        if not isinstance(code, str) or not code.strip():
            return failure(400, "Enter your sign-in code.")
        try:
            session = await run_in_threadpool(store.redeem_web_code, code)
        except RateLimitedError as exc:
            return failure(429, str(exc))
        except NotFoundError as exc:
            return failure(403, str(exc))
        response = JSONResponse(
            {"signed_in": True, "name": session["name"], "time_zone": settings.timezone, "version": __version__},
            status_code=201,
            headers=NO_STORE,
        )
        remember(response, session["token"])
        return response

    @mcp.custom_route("/web/api/sign-out", methods=["POST"], include_in_schema=False)
    async def sign_out(request: Request) -> Response:
        if refused := refuse_cross_site(request):
            return refused
        session = await session_for(request)
        if session is not None:
            await run_in_threadpool(store.revoke_web_session, session["id"])
        response = JSONResponse({"signed_in": False}, headers=NO_STORE)
        response.delete_cookie(COOKIE, path="/", secure=True, httponly=True, samesite="strict")
        return response

    @mcp.custom_route("/web/api/tools/{tool}", methods=["POST"], include_in_schema=False)
    async def call_tool(request: Request) -> Response:
        if refused := refuse_cross_site(request):
            return refused
        if await session_for(request) is None:
            return failure(401, "Sign in again.")
        name = request.path_params["tool"]
        if name not in TOOLS:
            return failure(404, "Unknown tool.")
        try:
            arguments = await read_json(request)
        except ValueError as exc:
            return failure(400, str(exc))
        if not isinstance(arguments, dict):
            return failure(400, "Expected a JSON object")
        try:
            result = await mcp.call_tool(name, arguments)
        except UnknownToolError:
            return failure(404, "Unknown tool.")
        except ValidationError as exc:
            return failure(422, explain(exc))
        except ToolError as exc:
            return failure(400, str(exc))
        return JSONResponse(result.structured_content, headers=NO_STORE)

    # Connected AI apps and MCP install details

    @mcp.custom_route("/web/api/agents", methods=["GET"], include_in_schema=False)
    async def agents(request: Request) -> Response:
        if await session_for(request) is None:
            return failure(401, "Sign in again.")
        grants = await run_in_threadpool(store.list_agent_grants)
        url = settings.public_url
        mcp_url = f"{url}/mcp" if url else None
        return JSONResponse(
            {
                "sign_in": oauth is not None,
                "mcp_url": mcp_url,
                "marketplace_url": f"{url}{REPOSITORY}" if url else None,
                "plugin": PLUGIN,
                "marketplace": MARKETPLACE,
                "token_env": TOKEN_ENV,
                "install": mcp_install(mcp_url) if mcp_url else None,
                "agents": [
                    {key: grant[key] for key in ("id", "name", "created_at", "last_used_at")} for grant in grants
                ],
            },
            headers=NO_STORE,
        )

    @mcp.custom_route("/web/api/agents/{grant_id}/revoke", methods=["POST"], include_in_schema=False)
    async def revoke_agent(request: Request) -> Response:
        if refused := refuse_cross_site(request):
            return refused
        if await session_for(request) is None:
            return failure(401, "Sign in again.")
        revoked = await run_in_threadpool(store.revoke_agent_grant, request.path_params["grant_id"])
        return JSONResponse({"revoked": revoked}, headers=NO_STORE)

    expired = "This sign-in request expired or was already answered. Start the sign-in again from your agent."

    @mcp.custom_route("/web/api/connect/{request_id}", methods=["GET"], include_in_schema=False)
    async def connect_request(request: Request) -> Response:
        if await session_for(request) is None:
            return failure(401, "Sign in again.")
        details = oauth.pending(request.path_params["request_id"]) if oauth else None
        if details is None:
            return failure(404, expired)
        return JSONResponse(details, headers=NO_STORE)

    @mcp.custom_route("/web/api/connect/{request_id}", methods=["POST"], include_in_schema=False)
    async def connect_decision(request: Request) -> Response:
        if refused := refuse_cross_site(request):
            return refused
        if await session_for(request) is None:
            return failure(401, "Sign in again.")
        try:
            body = await read_json(request)
        except ValueError as exc:
            return failure(400, str(exc))
        allow = body.get("allow") if isinstance(body, dict) else None
        if not isinstance(allow, bool):
            return failure(400, "Choose allow or deny.")
        redirect = oauth.decide(request.path_params["request_id"], allow=allow) if oauth else None
        if redirect is None:
            return failure(404, expired)
        return JSONResponse({"redirect": redirect}, headers=NO_STORE)
