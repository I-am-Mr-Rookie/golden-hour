import { test, expect, type Page } from "@playwright/test";
import { spawn, execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { createServer } from "node:https";
import { request } from "node:http";
import { once } from "node:events";
import { resolve } from "node:path";
import { getCertificate } from "@vitejs/plugin-basic-ssl";
import { createServer as socket } from "node:net";

const docker = (...args: string[]) =>
  execFileSync("docker", args, { encoding: "utf8" }).trim();
test("sign in, reload, session expiry and sign out", async ({ browser }) => {
  test.setTimeout(100000);
  const container = docker(
    "run",
    "--rm",
    "-d",
    "-p",
    "127.0.0.1::5432",
    "-e",
    "POSTGRES_HOST_AUTH_METHOD=trust",
    "postgres:17",
  );
  const pass = randomUUID();
  const tls = await getCertificate(resolve("node_modules/.vite/basic-ssl"));
  const probe = socket().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const backend = (probe.address() as { port: number }).port;
  probe.close();
  const proxy = createServer({ key: tls, cert: tls }, (req, res) => {
    const upstream = request(
      {
        host: "127.0.0.1",
        port: backend,
        path: req.url,
        method: req.method,
        headers: req.headers,
      },
      (r) => {
        res.writeHead(r.statusCode!, r.headers);
        r.pipe(res);
      },
    );
    upstream.on("error", () => {
      res.writeHead(502);
      res.end();
    });
    req.pipe(upstream);
  }).listen(0, "127.0.0.1");
  await once(proxy, "listening");
  const port = (proxy.address() as { port: number }).port;
  const base = "https://127.0.0.1:" + port;
  const local = "https://localhost:" + port;
  let child: ReturnType<typeof spawn> | undefined;
  try {
    const binding = docker("port", container, "5432/tcp");
    await expect
      .poll(
        () => {
          try {
            return docker(
              "exec",
              container,
              "pg_isready",
              "-h",
              "127.0.0.1",
              "-U",
              "postgres",
            ).includes("accepting");
          } catch {
            return false;
          }
        },
        { timeout: 18000 },
      )
      .toBe(true);
    const bin = resolve(
      "../target/debug/golden-hour" +
        (process.platform === "win32" ? ".exe" : ""),
    );
    child = spawn(bin, [], {
      env: {
        ...process.env,
        CITY_URL: "http://127.0.0.1:1",
        CITY_KEY: randomUUID(),
        CITY_INSTANCE: "browser",
        PORT: String(backend),
        DATABASE_URL: "postgres://postgres@" + binding + "/postgres",
        PORTAL_ORIGIN: base + "," + local,
        ADMIN_EMAIL: "admin@portal.test",
        ADMIN_PASSWORD: pass,
        BCB_EMAIL: "officer@portal.test",
        BCB_PASSWORD: pass,
        NEON_EMAIL: undefined,
        NEON_PASSWORD: undefined,
        OPENAI_API_KEY: undefined,
        META_API_KEY: undefined,
      },
      windowsHide: true,
    });
    await expect
      .poll(
        async () =>
          fetch("http://127.0.0.1:" + backend + "/healthz")
            .then((r) => r.status)
            .catch(() => 0),
        { timeout: 15000 },
      )
      .toBe(200);

    const context = await browser.newContext({
      ignoreHTTPSErrors: true,
      viewport: { width: 1366, height: 900 },
    });
    const page = await context.newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    async function screen(p: Page, name: string) {
      if (process.env.PORTAL_SHOTS)
        await p.screenshot({
          path: resolve(process.env.PORTAL_SHOTS, name + ".png"),
        });
    }
    async function login(email: string, password: string) {
      await page.getByLabel("Work email").fill(email);
      await page.getByLabel("Password", { exact: true }).fill(password);
      await page.getByRole("button", { name: "Sign in", exact: true }).click();
    }
    const entry = page.getByRole("heading", { name: "Welcome back" });
    const response = await page.goto(base + "/login");
    expect(response?.headers()["content-security-policy"]).toContain(
      "frame-ancestors 'none'",
    );
    await expect(entry).toBeVisible();
    await page.route(
      "**/api/me",
      (route) =>
        route.fulfill({
          json: {
            email: "officer@portal.test",
            role: "bank",
            status: "approved",
            bank: ["BCB"],
          },
        }),
      { times: 1 },
    );
    await page.reload();
    await expect(page.getByRole("alert")).toContainText(
      "Could not confirm your session",
    );
    await page.getByRole("button", { name: "Retry" }).click();
    await expect(entry).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    await screen(page, "auth-desktop");
    await login("admin@portal.test", randomUUID());
    await expect(page.getByRole("alert")).toContainText("Unable to sign in");
    await expect(page.getByLabel("Password", { exact: true })).toHaveValue("");
    await login("admin@portal.test", pass);
    await expect(page.getByText("Super admin")).toBeVisible();
    await page.reload();
    await expect(page.getByText("Super admin")).toBeVisible();
    const second = await context.newPage();
    await second.goto(base);
    await expect(second.getByText("Super admin")).toBeVisible();
    await page.getByRole("button", { name: "Sign out" }).click();
    await expect(entry).toBeVisible();
    await expect(
      second.getByRole("heading", { name: "Welcome back" }),
    ).toBeVisible();
    await second.close();
    await page.setViewportSize({ width: 390, height: 844 });
    await screen(page, "auth-mobile");
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth),
    ).toBeLessThanOrEqual(390);
    await login("officer@portal.test", pass);
    await expect(
      page.getByText("Fraud officer · Byte City Bank"),
    ).toBeVisible();
    docker(
      "exec",
      container,
      "psql",
      "-v",
      "ON_ERROR_STOP=1",
      "-U",
      "postgres",
      "-c",
      "UPDATE portal_sessions SET expires_at=now()",
    );
    await page.reload();
    await expect(entry).toBeVisible();

    // Passkey MFA enrollment, sign-in, password recovery preserving MFA, reauth, and inactivity timeout on localhost.
    await page.setViewportSize({ width: 1366, height: 900 });
    const cdp = await context.newCDPSession(page);
    await cdp.send("WebAuthn.enable");
    await cdp.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });
    await page.goto(local + "/login");
    await login("admin@portal.test", pass);
    await expect(page.getByText("Super admin")).toBeVisible();
    await page.getByRole("button", { name: "Account security" }).click();
    await page.getByRole("button", { name: "Enable passkey" }).click();
    await expect(page.getByText("Password and passkey required.")).toBeVisible();

    // Generate single-use recovery code before signing out.
    await page
      .getByRole("button", { name: "Generate code and invalidate previous code" })
      .click();
    const recoveryCode = (await page.locator(".security code").textContent())!.trim();
    expect(recoveryCode).toHaveLength(64);

    // Sign out and sign back in: password + passkey second factor succeeds.
    await page.getByRole("button", { name: "Sign out" }).click();
    await expect(entry).toBeVisible();
    await login("admin@portal.test", pass);
    await expect(page.getByText("Super admin")).toBeVisible();

    // Aged session triggers REAUTH_REQUIRED on sensitive actions while staying signed in.
    docker(
      "exec",
      container,
      "psql",
      "-v",
      "ON_ERROR_STOP=1",
      "-U",
      "postgres",
      "-c",
      "UPDATE portal_sessions SET created_at = now() - interval '6 minutes'",
    );
    await page.getByRole("button", { name: "Account security" }).click();
    await page
      .getByRole("button", { name: "Generate code and invalidate previous code" })
      .click();
    await expect(page.getByRole("alert")).toContainText(
      "sign out and sign in again",
    );

    // 15-minute inactivity timeout logs the user out on reload.
    docker(
      "exec",
      container,
      "psql",
      "-v",
      "ON_ERROR_STOP=1",
      "-U",
      "postgres",
      "-c",
      "UPDATE portal_sessions SET last_active = now() - interval '16 minutes'",
    );
    await page.reload();
    await expect(entry).toBeVisible();

    // Password recovery rotates the password while still requiring the enrolled passkey.
    const nextPass = randomUUID();
    await page.getByRole("button", { name: "Use recovery code" }).click();
    await page.getByLabel("Work email").fill("admin@portal.test");
    await page.getByLabel("Recovery code").fill(recoveryCode);
    await page.getByLabel("New password", { exact: true }).fill(nextPass);
    await page.getByRole("button", { name: "Reset password" }).click();
    await expect(page.getByText("Password changed. Sign in again.")).toBeVisible();
    await login("admin@portal.test", nextPass);
    await expect(page.getByText("Super admin")).toBeVisible();
    await page.getByRole("button", { name: "Sign out" }).click();
    await expect(entry).toBeVisible();

    // Bank officer sign-up via /signup, pending approval screen, duplicate rejection, and post-approval sign-in.
    const signupPass = randomUUID();
    await page.goto(base + "/signup");
    await expect(
      page.getByRole("heading", { name: "Request bank access" }),
    ).toBeVisible();
    await page.getByLabel("Bank").selectOption("DOEL");
    await page.getByLabel("Work email").fill("doel-officer@portal.test");
    await page.getByLabel("Password", { exact: true }).fill("password1234");
    await page.getByRole("button", { name: "Create account" }).click();
    await expect(page.getByRole("alert")).toContainText("uncommon password");
    await page.getByLabel("Password", { exact: true }).fill(signupPass);
    await page.getByRole("button", { name: "Create account" }).click();
    await expect(
      page.getByRole("heading", { name: "Approval pending" }),
    ).toBeVisible();
    await expect(page.getByText("Fraud officer · Doel Wallet")).toBeVisible();
    await expect(
      page.getByText("Your bank access is awaiting approval."),
    ).toBeVisible();
    await page.getByRole("button", { name: "Sign out" }).click();
    await page.goto(base + "/login");
    await page.getByRole("button", { name: "Request bank access" }).click();
    await page.getByLabel("Bank").selectOption("DOEL");
    await page.getByLabel("Work email").fill("doel-officer@portal.test");
    await page.getByLabel("Password", { exact: true }).fill(signupPass);
    await page.getByRole("button", { name: "Create account" }).click();
    await expect(page.getByRole("alert")).toContainText(
      "already uses this email",
    );
    await page.getByRole("button", { name: "Back to sign in" }).click();
    // Admin approves the newly signed-up bank officer via Bank Access dashboard tab.
    await page.goto(local + "/login");
    await login("admin@portal.test", nextPass);
    await expect(page.getByText("Super admin")).toBeVisible();
    await page.getByRole("button", { name: /Bank Access/ }).click();
    await page.reload();
    await expect(
      page.getByRole("heading", { name: "Bank Portal Access" }),
    ).toBeVisible();
    await expect(page.getByText("doel-officer@portal.test")).toBeVisible();
    await page.getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);
    await page.getByRole("button", { name: "Sign out" }).click();

    // Approved DOEL officer signs in, sees dashboard, and publishes a notice.
    await page.goto(base + "/login");
    await login("doel-officer@portal.test", signupPass);
    await expect(
      page.getByRole("heading", { name: "Welcome back, Doel Wallet!" }),
    ).toBeVisible();
    await expect(page.getByText("Fraud officer · Doel Wallet")).toBeVisible();
    await page.getByRole("button", { name: /Notices/ }).click();
    await page.getByLabel("Title").fill("Thursday hours");
    await page.getByLabel("Details").fill("Branches close at 2 PM on Thursdays.");
    await page.getByRole("button", { name: "Publish notice" }).click();
    await expect(page.getByText("Thursday hours")).toBeVisible();
    await page.getByRole("button", { name: /Cases/ }).click();
    await expect(page.getByLabel("Search cases")).toBeVisible();
    await page.getByRole("button", { name: /Documents/ }).click();
    await expect(page.getByLabel("Search documents")).toBeVisible();

    expect(errors).toEqual([]);
    await context.close();
  } finally {
    child?.kill();
    proxy.closeAllConnections();
    proxy.close();
    docker("stop", "-t", "2", container);
  }
});
