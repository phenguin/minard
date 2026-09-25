// Per-viewer code scope choice. Storage can be missing or throw (private
// windows, blocked site data); then the page uses the default.
const KEY = "minard.codeScope";

export const storedScope = (() => {
  try {
    return window.localStorage.getItem(KEY) || "production";
  } catch (_e) {
    return "production";
  }
})();

export const storeScopeAndReload = (value) => () => {
  try {
    window.localStorage.setItem(KEY, value);
  } catch (_e) {
    // The reload then keeps the current scope.
  }
  window.location.reload();
};
