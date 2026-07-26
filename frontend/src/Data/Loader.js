// When served behind the edge router at /code/, route API through it.
// Otherwise (local dev / LAN / tailnet), hit the backend on the SAME host the
// page was loaded from — a hardcoded localhost breaks any remote access.
// Overrides via URL query params:
//   ?api=4000                  — same host, different port
//   ?api=https://host:8443     — full origin
export const apiBaseUrl = (() => {
  if (window.location.pathname.startsWith("/code")) return "/code";
  const params = new URLSearchParams(window.location.search);
  const api = params.get("api") || "3000";
  if (api.includes("://")) return api.replace(/\/$/, "");
  const host = window.location.hostname || "localhost";
  return window.location.protocol + "//" + host + ":" + api;
})();
