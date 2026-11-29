"""Agent sign-in: the hub is its own OAuth 2.1 authorization server for MCP clients such as Claude Code and Codex.

An agent registers itself (dynamic client registration) and sends the user's browser to /authorize. The hub forwards
the browser to the web UI, where the signed-in user approves or denies the agent. Approval creates one revocable
agent grant with opaque, rotating tokens; only their hashes are stored. Agents may only return to the computer they
run on (loopback redirect URIs), and RELAY_HUB_MCP_TOKEN keeps working for clients configured with it.
"""

from __future__ import annotations

import hmac
import secrets
import time
from dataclasses import dataclass
from typing import Any
from urllib.parse import urlsplit

from fastmcp.server.auth import AccessToken, OAuthProvider
from mcp.server.auth.provider import (
    AuthorizationCode,
    AuthorizationParams,
    AuthorizeError,
    RefreshToken,
    RegistrationError,
    TokenError,
    construct_redirect_uri,
)
from mcp.server.auth.settings import ClientRegistrationOptions, RevocationOptions
from mcp.shared.auth import OAuthClientInformationFull, OAuthToken
from starlette.concurrency import run_in_threadpool

from .config import Settings
from .store import AGENT_ACCESS_LIFETIME, Store, hash_secret

SCOPE = "relay"
LOOPBACK = {"localhost", "127.0.0.1", "::1"}
# The user has this long to approve an agent in the browser, and the agent this long to redeem the code.
REQUEST_SECONDS = 10 * 60
CODE_SECONDS = 5 * 60
# Anyone who can reach the hub can start a sign-in; only this many wait for an answer at once.
MAX_PENDING = 100


@dataclass(frozen=True)
class Pending:
    client_id: str
    name: str
    params: AuthorizationParams
    expires_at: float


def is_loopback(uri: Any) -> bool:
    parts = urlsplit(str(uri))
    return parts.scheme == "http" and parts.hostname in LOOPBACK


def display_name(client: OAuthClientInformationFull) -> str:
    """The name the agent gave itself, such as "Claude Code (relay-hub)"."""
    return " ".join((client.client_name or "").split())[:80] or "MCP client"


class HubAuth(OAuthProvider):
    def __init__(self, store: Store, settings: Settings) -> None:
        if not settings.public_url:
            raise ValueError("Agent sign-in needs RELAY_HUB_PUBLIC_URL")
        super().__init__(
            base_url=settings.public_url,
            client_registration_options=ClientRegistrationOptions(
                enabled=True, valid_scopes=[SCOPE], default_scopes=[SCOPE]
            ),
            revocation_options=RevocationOptions(enabled=True),
        )
        self.store = store
        self.public_url = settings.public_url
        self.resource = f"{settings.public_url}/mcp"
        self._static = settings.mcp_token.encode()
        # Short-lived and single-use, so memory is enough: a restart only means trying again.
        self._requests: dict[str, Pending] = {}
        self._codes: dict[str, AuthorizationCode] = {}

    # Registration

    async def get_client(self, client_id: str) -> OAuthClientInformationFull | None:
        metadata = await run_in_threadpool(self.store.oauth_client, client_id)
        return OAuthClientInformationFull.model_validate_json(metadata) if metadata else None

    async def register_client(self, client_info: OAuthClientInformationFull) -> None:
        # Desktop apps such as Cursor and VS Code register a loopback URI alongside web or custom-scheme fallbacks;
        # keep only loopback URIs so the client can only ever return to the user's own computer.
        loopback = [uri for uri in client_info.redirect_uris or [] if is_loopback(uri)]
        if not loopback:
            raise RegistrationError(
                "invalid_redirect_uri",
                "Relay Hub signs in apps on your own computer only: use an http://localhost or http://127.0.0.1"
                " redirect URI.",
            )
        client_info.redirect_uris = loopback
        assert client_info.client_id is not None  # noqa: S101 - the SDK assigns it before calling us
        await run_in_threadpool(
            self.store.save_oauth_client,
            client_info.client_id,
            display_name(client_info),
            client_info.model_dump_json(exclude_none=True),
        )

    # Authorization: the browser goes to the web UI, which calls pending() and decide()

    async def authorize(self, client: OAuthClientInformationFull, params: AuthorizationParams) -> str:
        if params.resource and params.resource.rstrip("/") not in {self.resource, self.public_url}:
            raise AuthorizeError("invalid_request", "This Relay Hub only issues tokens for its own MCP endpoint.")
        if not is_loopback(params.redirect_uri):
            raise AuthorizeError("invalid_request", "Only apps on your own computer can sign in.")
        self._prune()
        while len(self._requests) >= MAX_PENDING:
            del self._requests[next(iter(self._requests))]
        request_id = secrets.token_urlsafe(24)
        assert client.client_id is not None  # noqa: S101
        self._requests[request_id] = Pending(
            client.client_id, display_name(client), params, time.time() + REQUEST_SECONDS
        )
        return f"{self.public_url}/#/connect/{request_id}"

    def pending(self, request_id: str) -> dict[str, Any] | None:
        """What the approval page shows: the agent's own name and where the browser returns."""
        self._prune()
        request = self._requests.get(request_id)
        if request is None:
            return None
        redirect = urlsplit(str(request.params.redirect_uri))
        return {
            "name": request.name,
            "returns_to": redirect.netloc,
            "expires_in": int(request.expires_at - time.time()),
        }

    def decide(self, request_id: str, *, allow: bool) -> str | None:
        """Approve or deny a request once. Returns where to send the browser: back to the agent."""
        self._prune()
        request = self._requests.pop(request_id, None)
        if request is None:
            return None
        params = request.params
        if not allow:
            return construct_redirect_uri(
                str(params.redirect_uri),
                error="access_denied",
                error_description="Denied on the Relay Hub.",
                state=params.state,
            )
        code = secrets.token_urlsafe(32)
        self._codes[hash_secret(code)] = AuthorizationCode(
            code=code,
            client_id=request.client_id,
            scopes=params.scopes or [SCOPE],
            expires_at=time.time() + CODE_SECONDS,
            code_challenge=params.code_challenge,
            redirect_uri=params.redirect_uri,
            redirect_uri_provided_explicitly=params.redirect_uri_provided_explicitly,
            resource=params.resource,
        )
        return construct_redirect_uri(str(params.redirect_uri), code=code, state=params.state)

    def _prune(self) -> None:
        now = time.time()
        for request_id in [key for key, value in self._requests.items() if value.expires_at < now]:
            del self._requests[request_id]
        for code in [key for key, value in self._codes.items() if value.expires_at < now]:
            del self._codes[code]

    # Tokens

    async def load_authorization_code(
        self, client: OAuthClientInformationFull, authorization_code: str
    ) -> AuthorizationCode | None:
        self._prune()
        code = self._codes.get(hash_secret(authorization_code))
        return code if code and code.client_id == client.client_id else None

    async def exchange_authorization_code(
        self, client: OAuthClientInformationFull, authorization_code: AuthorizationCode
    ) -> OAuthToken:
        if self._codes.pop(hash_secret(authorization_code.code), None) is None:
            raise TokenError("invalid_grant", "This sign-in code was already used.")
        grant = await run_in_threadpool(
            self.store.create_agent_grant,
            authorization_code.client_id,
            display_name(client),
            authorization_code.scopes,
            authorization_code.resource,
        )
        return self._token(grant, authorization_code.scopes)

    async def load_refresh_token(self, client: OAuthClientInformationFull, refresh_token: str) -> RefreshToken | None:
        grant = await run_in_threadpool(self.store.agent_grant_for_refresh, refresh_token)
        if grant is None or grant["client_id"] != client.client_id:
            return None
        # Expiry is enforced by the store, which slides it on every refresh.
        return RefreshToken(
            token=refresh_token, client_id=grant["client_id"], scopes=grant["scopes"], resource=grant["resource"]
        )

    async def exchange_refresh_token(
        self, client: OAuthClientInformationFull, refresh_token: RefreshToken, scopes: list[str]
    ) -> OAuthToken:
        grant = await run_in_threadpool(self.store.rotate_agent_grant, refresh_token.token)
        if grant is None:
            raise TokenError("invalid_grant", "This agent was disconnected. Sign in again.")
        return self._token(grant, scopes)

    @staticmethod
    def _token(grant: dict[str, Any], scopes: list[str]) -> OAuthToken:
        return OAuthToken(
            access_token=grant["access_token"],
            token_type="Bearer",  # noqa: S106
            expires_in=int(AGENT_ACCESS_LIFETIME.total_seconds()),
            refresh_token=grant["refresh_token"],
            scope=" ".join(scopes),
        )

    async def load_access_token(self, token: str) -> AccessToken | None:  # type: ignore[override]
        if hmac.compare_digest(token.encode(), self._static):
            return AccessToken(token="mcp-client", client_id="mcp-client", scopes=[])  # noqa: S106
        if not token.startswith("rha_"):
            return None
        grant = await run_in_threadpool(self.store.authenticate_agent, token)
        if grant is None:
            return None
        # The store checks expiry against its own clock.
        return AccessToken(
            token=token, client_id=grant["client_id"], scopes=grant["scopes"], resource=grant["resource"]
        )

    async def revoke_token(self, token: AccessToken | RefreshToken) -> None:
        await run_in_threadpool(self.store.revoke_agent_token, token.token)
