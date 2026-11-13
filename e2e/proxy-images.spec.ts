import { expect, test } from "@playwright/test";

const urls = {
  cover: "https://images.invalid/cover.png",
  preview: "https://images.invalid/preview.png",
  cached: "https://images.invalid/cached.png",
};

test("saving a working proxy recovers mounted failed images without disturbing cached successes", async ({ page }) => {
  await page.addInitScript(() => {
    const png = "/e2e/fixtures/synthetic.png";
    const config = {
      site: "e", proxyType: "none", proxyHost: "", proxyPort: 0,
      dohEnabled: false, hosts: {}, imageCacheSizeMb: 500,
      thumbResolution: 0, imageResolution: "a", fixThumbUrl: true,
    };
    const fixture = { calls: {} as Record<string, number>, saveAttempts: 0, proxyApplied: false };
    (window as unknown as { __proxyFixture: typeof fixture }).__proxyFixture = fixture;
    (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
      invoke: async (command: string, args: { url?: string; config?: typeof config } = {}) => {
        switch (command) {
          case "get_network_config": return { ...config };
          case "set_network_config":
            fixture.saveAttempts++;
            if (args.config?.proxyHost === "failed.local") throw new Error("Synthetic settings failure");
            fixture.proxyApplied = args.config?.proxyType === "socks5" && args.config.proxyHost === "127.0.0.1" && args.config.proxyPort === 7890;
            if (!fixture.proxyApplied) throw new Error("Unexpected proxy settings");
            return args.config;
          case "get_image": {
            const url = args.url!;
            fixture.calls[url] = (fixture.calls[url] ?? 0) + 1;
            if (url.endsWith("/cached.png") || fixture.proxyApplied) return png;
            throw new Error("Synthetic image connection failure");
          }
          default: throw new Error(`Unexpected IPC command: ${command}`);
        }
      },
    };
  });

  await page.goto("/e2e/fixtures/proxy-images.html");
  const calls = () => page.evaluate(() => (window as unknown as { __proxyFixture: { calls: Record<string, number> } }).__proxyFixture.calls);
  await expect(page.getByRole("button", { name: "Retry loading Cover" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Preview" })).toBeVisible();
  const cached = page.locator('img[alt="Cached"]');
  await expect(cached).toBeVisible();
  await expect.poll(() => cached.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  expect(await calls()).toEqual({ [urls.cover]: 1, [urls.preview]: 1, [urls.cached]: 1 });

  await page.getByLabel("Proxy type").selectOption("socks5");
  await expect(page.getByText("The SOCKS5 proxy resolves destination domains; destination hosts overrides and DoH are bypassed.")).toBeVisible();
  await page.getByLabel("Proxy host").fill("failed.local");
  await page.getByLabel("Proxy port").fill("7890");
  await page.getByRole("button", { name: "Apply", exact: true }).click();
  await expect(page.getByText("Could not apply network settings")).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Cover" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Preview" })).toBeVisible();
  expect(await calls()).toEqual({ [urls.cover]: 1, [urls.preview]: 1, [urls.cached]: 1 });

  await page.getByLabel("Proxy host").fill("127.0.0.1");
  await page.getByRole("button", { name: "Apply", exact: true }).click();
  for (const alt of ["Cover", "Preview"]) {
    const image = page.locator(`img[alt="${alt}"]`);
    await expect(image).toBeVisible();
    await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  }
  await expect(cached).toBeVisible();
  expect(await calls()).toEqual({ [urls.cover]: 2, [urls.preview]: 2, [urls.cached]: 1 });
});
