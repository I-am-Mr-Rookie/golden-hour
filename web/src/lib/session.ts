export type Account = { email: string } & (
  | { role: "admin"; bank: null; status: "approved" }
  | { role: "bank"; bank: string; status: "approved" | "pending" }
);

export const banks: Record<string, string> = {
  BCB: "Byte City Bank",
  DOEL: "Doel Wallet",
  NEON: "Neon Bank",
  OHB: "Old Harbour Bank",
  SKY: "Skyline Bank",
};

export async function request(
  path:
    | "me"
    | "login"
    | "signup"
    | "logout"
    | "security"
    | "recover"
    | "recovery-code"
    | "activity"
    | "revoke"
    | "passkey/start"
    | "passkey/finish"
    | "passkey/login",
  body?: object,
  signal?: AbortSignal,
) {
  const timeout = AbortSignal.timeout(15000);
  const response = await fetch("/api/" + path, {
    method: path === "me" || path === "security" ? "GET" : "POST",
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
    credentials: "same-origin",
    mode: "same-origin",
    redirect: "error",
    cache: "no-store",
    headers: body ? { "Content-Type": "application/json" } : undefined,
    body: body ? JSON.stringify(body) : undefined,
  });
  if (path === "me" && response.status === 401) return null;
  if (!response.ok) {
    if (
      response.status === 403 &&
      path !== "login" &&
      (await response.json().catch(() => null))?.error === "REAUTH_REQUIRED"
    )
      throw new Error(
        "For security, sign out and sign in again before continuing.",
      );
    if (path === "signup" && response.status === 409)
      throw new Error(
        "An account already uses this email. Try signing in instead.",
      );
    if (path === "signup" && response.status === 400)
      throw new Error(
        "Check your bank and email, and choose an uncommon password of 12–128 bytes.",
      );
    if (path === "recover" && [400, 401].includes(response.status))
      throw new Error(
        "Check your email and code. Choose an uncommon password of 12–128 bytes.",
      );
    if (response.status === 429)
      throw new Error("Sign-in is busy. Please wait a moment and try again.");
    if (path === "passkey/login" && [400, 401, 403].includes(response.status))
      throw new Error("Unable to verify your passkey. Please try again.");
    if (path === "login" && [400, 401, 403].includes(response.status))
      throw new Error(
        "Unable to sign in. Check your details and account access, or try again in a minute.",
      );
    throw new Error(
      "The service could not complete your request. Please try again.",
    );
  }
  return response;
}

export async function currentAccount(
  signal?: AbortSignal,
): Promise<Account | null> {
  const response = await request("me", undefined, signal);
  if (!response) return null;
  const user = await response.json();
  const admin =
    user?.role === "admin" && user.bank === null && user.status === "approved";
  const officer =
    user?.role === "bank" &&
    typeof user.bank === "string" &&
    Object.hasOwn(banks, user.bank) &&
    ["approved", "pending"].includes(user.status);
  if (typeof user?.email !== "string" || (!admin && !officer))
    throw new Error("Could not confirm your session.");
  return user;
}

export async function signUp(bank: string, email: string, password: string) {
  await request("signup", { bank, email: email.trim(), password });
  const account = await currentAccount();
  if (!account)
    throw new Error(
      "Could not start a session. Open the HTTPS site and allow its cookies.",
    );
  return account;
}
export async function signIn(email: string, password: string) {
  const result = await (await request("login", {
    email: email.trim(),
    password,
  }))!.json();
  if (result.options) await passkey(result);
  const account = await currentAccount();
  if (!account)
    throw new Error(
      "Could not start a session. Open the HTTPS site and allow its cookies.",
    );
  return account;
}
export async function passkey(login?: {
  id: string;
  options: { publicKey: PublicKeyCredentialRequestOptionsJSON };
}) {
  if (!window.PublicKeyCredential?.parseRequestOptionsFromJSON)
    throw new Error("Use a browser that supports passkeys.");
  const { id, options } =
    login ?? (await (await request("passkey/start"))!.json());
  const credential = login
    ? await navigator.credentials.get({
        publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(
          options.publicKey,
        ),
      })
    : await navigator.credentials.create({
        publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(
          options.publicKey,
        ),
      });
  if (!(credential instanceof PublicKeyCredential))
    throw new Error("Passkey verification cancelled.");
  await request(login ? "passkey/login" : "passkey/finish", {
    id,
    credential: credential.toJSON(),
  });
}
export async function signOut() {
  await request("logout");
}
