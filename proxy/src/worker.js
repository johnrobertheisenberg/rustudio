/**
 * Cloudflare Worker proxy for Rustudio Web (`/__rbx/<host>/<path>`).
 *
 * Mirrors `handleRbxProxy` in `scripts/serve-web.mjs` so browser sessions can
 * reach `*.roblox.com` and `*.rbxcdn.com` without CORS blocks while keeping
 * `.ROBLOSECURITY` cookies strictly ephemeral (never stored or logged).
 */

const RBX_HOST_RE = /^([a-z0-9-]+\.)+(roblox\.com|rbxcdn\.com)$/i;
const RBXCDN_HOST_RE = /^([a-z0-9-]+\.)+rbxcdn\.com$/i;
const DEFAULT_ALLOWED_ORIGINS = [
  "https://web.rustudio.org",
  "https://rustudio.org",
];

function parseAllowedOrigins(env) {
  const raw = typeof env?.ALLOWED_ORIGINS === "string" ? env.ALLOWED_ORIGINS : "";
  const list = raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  return new Set(list.length > 0 ? list : DEFAULT_ALLOWED_ORIGINS);
}

function isOriginAllowed(origin, requestOrigin, allowedOrigins) {
  if (!origin) return true;
  return origin === requestOrigin || allowedOrigins.has(origin);
}

const EXTRA_REQ_HEADERS = [
  "robloxctx-authenticated-userid",
  "roblox-place-id",
  "roblox-universe-id",
  "requester",
  "playercount",
  "rbx-use-universe-rate-limiting",
  "content-md5",
  "if-match",
  "if-none-match",
];

function corsHeaders(origin, requestOrigin, allowedOrigins) {
  if (!origin || !isOriginAllowed(origin, requestOrigin, allowedOrigins)) {
    return {};
  }
  return {
    "Access-Control-Allow-Origin": origin,
    "Access-Control-Allow-Methods": "GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS",
    "Access-Control-Allow-Headers":
      "Content-Type, Accept, x-csrf-token, x-rbx-cookie, x-rbx-user-agent, robloxctx-authenticated-userid, roblox-place-id, roblox-universe-id, requester, playercount, rbx-use-universe-rate-limiting, content-md5, if-match, if-none-match, roblox-object-attributes, roblox-object-userids",
    "Access-Control-Expose-Headers":
      "x-csrf-token, x-rbx-set-cookie, rblx-challenge-id, etag, content-md5, retry-after, roblox-object-version-id, roblox-object-created-time, roblox-object-version-created-time, roblox-object-attributes, roblox-object-userids",
    "Access-Control-Max-Age": "86400",
    Vary: "Origin",
  };
}

function extractRoblosecurity(headers) {
  const setCookies =
    typeof headers.getSetCookie === "function"
      ? headers.getSetCookie()
      : (headers.get("set-cookie") || "").split(/,(?=[^;]+=)/);

  for (const cookie of setCookies) {
    const match = /^\s*\.ROBLOSECURITY=([^;]+)/.exec(cookie);
    if (match && match[1] && match[1].trim()) {
      return match[1].trim();
    }
  }
  return null;
}

export async function handleRequest(request, env = {}, fetchImpl = fetch) {
  const url = new URL(request.url);
  const origin = request.headers.get("Origin");
  const allowedOrigins = parseAllowedOrigins(env);

  if (url.pathname === "/__rbx_health") {
    return new Response("ok\n", {
      status: 200,
      headers: {
        "Content-Type": "text/plain; charset=utf-8",
        "Cache-Control": "no-store",
        ...corsHeaders(origin, url.origin, allowedOrigins),
      },
    });
  }

  if (request.method === "POST" && url.pathname === "/__diag") {
    return new Response(null, { status: 204 });
  }

  if (!url.pathname.startsWith("/__rbx/")) {
    return new Response("Not found", { status: 404 });
  }

  // Handle CORS preflight when served on a separate origin (e.g. proxy.rustudio.org)
  if (request.method === "OPTIONS") {
    if (!isOriginAllowed(origin, url.origin, allowedOrigins)) {
      return new Response("Forbidden origin", { status: 403 });
    }
    return new Response(null, {
      status: 204,
      headers: corsHeaders(origin, url.origin, allowedOrigins),
    });
  }

  const secFetchSite = request.headers.get("Sec-Fetch-Site");
  if (
    !isOriginAllowed(origin, url.origin, allowedOrigins) ||
    (secFetchSite === "cross-site" && (!origin || !allowedOrigins.has(origin)))
  ) {
    return new Response("Forbidden origin", { status: 403 });
  }

  // Format: /__rbx/<host>/<path>?<query>
  const rest = url.pathname.slice("/__rbx/".length);
  const slash = rest.indexOf("/");
  const host = (slash === -1 ? rest : rest.slice(0, slash)).toLowerCase();
  const upstreamPath = slash === -1 ? "/" : rest.slice(slash);

  if (!RBX_HOST_RE.test(host)) {
    return new Response("Disallowed proxy host", {
      status: 403,
      headers: {
        "Content-Type": "text/plain; charset=utf-8",
        ...corsHeaders(origin, url.origin, allowedOrigins),
      },
    });
  }

  const rbxCookie = request.headers.get("x-rbx-cookie")?.replace(/[\r\n]/g, "").trim();

  // Quick Login (`auth-token-service` + `auth.roblox.com`) and authenticated
  // `.ROBLOSECURITY` requests require a consistent egress IP (Roblox binds
  // AuthToken, CSRF tokens, and Account Session Protection cookies to source IP).
  // When mounted on the same host as the origin server (e.g. web.rustudio.org),
  // pass those requests straight through to the static-IP origin while keeping
  // all unauthenticated / *.rbxcdn.com asset traffic on Cloudflare's edge.
  const passthroughHost = typeof env?.PASSTHROUGH_AUTH_HOST === "string" ? env.PASSTHROUGH_AUTH_HOST.trim().toLowerCase() : "";
  const isAuthFlow =
    host === "auth.roblox.com" ||
    (host === "apis.roblox.com" && upstreamPath.startsWith("/auth-token-service/"));
  if (passthroughHost && url.hostname.toLowerCase() === passthroughHost && (isAuthFlow || Boolean(rbxCookie))) {
    return fetchImpl(request);
  }

  const targetUrl = `https://${host}${upstreamPath}${url.search}`;
  const method = (request.method || "GET").toUpperCase();

  const reqUa = String(request.headers.get("x-rbx-user-agent") || "")
    .replace(/[\r\n]+/g, " ")
    .trim()
    .slice(0, 180);
  const allowedUa =
    reqUa.startsWith("RobloxStudio/WinInet") || reqUa.startsWith("Roblox/WinInet")
      ? reqUa
      : host === "gamejoin.roblox.com" || host === "gamepersistence.roblox.com"
        ? "RobloxStudio/WinInet"
        : "Roblox/WinInet";

  const upstreamHeaders = new Headers({
    "User-Agent": allowedUa,
    Accept: request.headers.get("Accept") || "*/*",
  });

  const contentType = request.headers.get("Content-Type");
  if (contentType) upstreamHeaders.set("Content-Type", contentType);

  const csrf = request.headers.get("x-csrf-token");
  if (csrf) upstreamHeaders.set("x-csrf-token", csrf);

  for (const name of EXTRA_REQ_HEADERS) {
    const val = request.headers.get(name);
    if (val != null) upstreamHeaders.set(name, val.replace(/[\r\n]+/g, " ").trim());
  }
  for (const [k, v] of request.headers.entries()) {
    const kl = k.toLowerCase();
    if (kl.startsWith("roblox-object-") && v != null) {
      upstreamHeaders.set(kl, v.replace(/[\r\n]+/g, " ").trim());
    }
  }

  if (rbxCookie) {
    upstreamHeaders.set("Cookie", `.ROBLOSECURITY=${rbxCookie}`);
  }

  const isPublicCdnAsset =
    !rbxCookie && (method === "GET" || method === "HEAD") && RBXCDN_HOST_RE.test(host);

  const init = {
    method,
    headers: upstreamHeaders,
    redirect: "follow",
  };

  if (method !== "GET" && method !== "HEAD") {
    init.body = request.body ?? (method === "POST" ? "" : undefined);
  }

  if (isPublicCdnAsset) {
    init.cf = {
      cacheEverything: true,
      cacheTtl: 86400,
    };
  }

  let upstream;
  try {
    upstream = await fetchImpl(targetUrl, init);
  } catch (err) {
    return new Response(`Roblox proxy error: ${err?.message || err}`, {
      status: 502,
      headers: {
        "Content-Type": "text/plain; charset=utf-8",
        "Cache-Control": "no-store",
        ...corsHeaders(origin, url.origin, allowedOrigins),
      },
    });
  }

  const outHeaders = new Headers(corsHeaders(origin, url.origin, allowedOrigins));
  outHeaders.set(
    "Cache-Control",
    isPublicCdnAsset && upstream.ok ? "public, max-age=86400" : "no-store"
  );

  for (const name of ["content-type", "x-csrf-token", "rblx-challenge-id"]) {
    const val = upstream.headers.get(name);
    if (val) outHeaders.set(name, val);
  }
  for (const [k, v] of upstream.headers.entries()) {
    const kl = k.toLowerCase();
    if (
      kl === "etag" ||
      kl === "content-md5" ||
      kl === "retry-after" ||
      kl.startsWith("roblox-object-")
    ) {
      outHeaders.set(kl, v);
    }
  }

  const setCookie = extractRoblosecurity(upstream.headers);
  if (setCookie) {
    outHeaders.set("x-rbx-set-cookie", setCookie);
  }

  return new Response(method === "HEAD" ? null : upstream.body, {
    status: upstream.status,
    headers: outHeaders,
  });
}

export default {
  fetch(request, env) {
    return handleRequest(request, env, fetch);
  },
};
