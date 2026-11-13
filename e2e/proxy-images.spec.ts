import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";

const png = readFileSync("e2e/fixtures/synthetic.png");

type Fixture = { saveAttempts: number; proxyApplied: boolean };

test("saving a working proxy recovers mounted failed images without disturbing loaded ones", async ({ page }) => {
  const calls: Record<string, number> = {};
  // Every image request goes through the served-URL form the app uses, so the
  // spec sees exactly the requests a proxy change would repeat.
  await page.route("**/fixture-images/remote?*", async (route) => {
    const url = new URL(route.request().url());
    const target = url.searchParams.get("u") ?? "";
    calls[target] = (calls[target] ?? 0) + 1;
    const proxyApplied = await page.evaluate(() => (window as unknown as { __proxyFixture: Fixture }).__proxyFixture.proxyApplied);
    if (!target.endsWith("/cached.png") && !proxyApplied) return route.abort("connectionrefused");
    return route.fulfill({ body: png, contentType: "image/png", headers: { "cache-control": "no-store" } });
  });

  await page.goto("/e2e/fixtures/proxy-images.html");
  await expect(page.getByRole("button", { name: "Retry loading Cover" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Preview" })).toBeVisible();
  const cached = page.locator('img[alt="Cached"]');
  await expect(cached).toBeVisible();
  await expect.poll(() => cached.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  expect(calls).toEqual({
    "https://images.invalid/cover.png": 1,
    "https://images.invalid/preview.png": 1,
    "https://images.invalid/cached.png": 1,
  });

  await page.getByLabel("Proxy type").selectOption("socks5");
  await expect(
    page.getByText("The SOCKS5 proxy resolves destination domains; destination hosts overrides and DoH are bypassed."),
  ).toBeVisible();
  await page.getByLabel("Proxy host").fill("failed.local");
  await page.getByLabel("Proxy port").fill("7890");
  await page.getByRole("button", { name: "Apply", exact: true }).click();
  await expect(page.getByText("Could not apply network settings")).toBeVisible();
  // A rejected save must not retry anything: the failures stay as they were.
  await expect(page.getByRole("button", { name: "Retry loading Cover" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Preview" })).toBeVisible();
  expect(calls).toEqual({
    "https://images.invalid/cover.png": 1,
    "https://images.invalid/preview.png": 1,
    "https://images.invalid/cached.png": 1,
  });

  await page.getByLabel("Proxy host").fill("127.0.0.1");
  await page.getByRole("button", { name: "Apply", exact: true }).click();
  for (const alt of ["Cover", "Preview"]) {
    const image = page.locator(`img[alt="${alt}"]`);
    await expect(image).toBeVisible();
    await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  }
  // Only the failures were retried; the loaded image kept its element.
  await expect(cached).toBeVisible();
  expect(calls).toEqual({
    "https://images.invalid/cover.png": 2,
    "https://images.invalid/preview.png": 2,
    "https://images.invalid/cached.png": 1,
  });
});
