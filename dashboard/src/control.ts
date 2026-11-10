/**
 * The owner's control surface. Every request carries `CONTROL_TOKEN` as a
 * bearer token; the engine refuses the route entirely when no token is set.
 * Errors are returned, never thrown, so a button can render what went wrong.
 */

export const TOKEN_KEY = "autobees.control.token";

export interface ControlResult {
  ok: boolean;
  error?: string;
}

function defaultStorage(): Storage | undefined {
  try {
    return typeof localStorage === "undefined" ? undefined : localStorage;
  } catch {
    // A blocked storage partition must not break the board.
    return undefined;
  }
}

export function readToken(storage?: Storage): string {
  try {
    return (storage ?? defaultStorage())?.getItem(TOKEN_KEY) ?? "";
  } catch {
    return "";
  }
}

export function writeToken(token: string, storage?: Storage): void {
  try {
    const store = storage ?? defaultStorage();
    if (!store) return;
    if (token) store.setItem(TOKEN_KEY, token);
    else store.removeItem(TOKEN_KEY);
  } catch {
    // Same reason as readToken: storage is advisory, not load-bearing.
  }
}

export async function control(
  path: string,
  body: unknown,
  token: string,
  fetcher: typeof fetch = fetch
): Promise<ControlResult> {
  if (!token) return { ok: false, error: "set the owner key" };
  let response: Response;
  try {
    response = await fetcher(path, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${token}`
      },
      body: JSON.stringify(body)
    });
  } catch {
    return { ok: false, error: "engine unreachable" };
  }
  if (response.ok) return { ok: true };
  if (response.status === 401) return { ok: false, error: "owner key rejected" };
  if (response.status === 503) {
    return { ok: false, error: "control disabled: set CONTROL_TOKEN" };
  }
  let message = "";
  try {
    // The engine's refusals are plain text from `(StatusCode, String)`;
    // other handlers may answer JSON. One read handles both.
    const text = (await response.text()).trim();
    try {
      const value = JSON.parse(text) as { error?: unknown };
      if (typeof value.error === "string") message = value.error;
    } catch {
      message = text;
    }
  } catch {
    // A body that cannot be read still has a status worth showing.
  }
  return { ok: false, error: message || `control failed (${response.status})` };
}
