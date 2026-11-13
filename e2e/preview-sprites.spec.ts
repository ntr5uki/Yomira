import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

test.use({ locale: "en-US" });

const spritePng = readFileSync("e2e/fixtures/preview-sprite.png");

// Read actual rendered screenshot pixels, not image styles or DOM geometry alone.
// Tiles are a fixed 3:4 frame with the picture centred inside, so sample near
// the frame's centre: that point is inside the picture whatever its aspect is.
async function samplePages(page: Page, pages: { number: number }[]) {
  const points: number[][] = [];
  for (const item of pages) {
    const box = await page.getByRole("link", { name: `Page ${item.number}`, exact: true }).boundingBox();
    if (!box) throw new Error(`Missing page ${item.number}`);
    for (const [x, y] of [[0.45, 0.45], [0.5, 0.5], [0.55, 0.55]]) {
      points.push([Math.round(box.x + box.width * x), Math.round(box.y + box.height * y)]);
    }
  }
  const png = await page.screenshot();
  const python = `import io,json,sys\nfrom PIL import Image\nim=Image.open(io.BytesIO(sys.stdin.buffer.read())).convert('RGB')\nprint(json.dumps([im.getpixel(tuple(p)) for p in json.loads(sys.argv[1])]))`;
  return JSON.parse(execFileSync("/usr/bin/python3", ["-c", python, JSON.stringify(points)], { input: png }).toString()) as number[][];
}

async function expectPixels(page: Page, items: { number: number; color: number[] }[]) {
  const expected = items.flatMap((item) => [item.color, item.color, item.color]);
  await expect.poll(() => samplePages(page, items), { timeout: 10_000 }).toEqual(expected);
}

async function waitForImage(page: Page, number: number) {
  await expect.poll(() => page.locator(`img[alt="Page ${number}"]`).evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0).catch(() => false)).toBe(true);
}

test("sprite slices, standalone image, responsive scaling, pagination and reader index", async ({ page }) => {
  await page.goto("/e2e/fixtures/preview-sprites.html");
  for (const n of [1, 2, 3, 4]) await waitForImage(page, n);
  const first = [
    { number: 1, color: [224, 32, 32] },
    { number: 2, color: [32, 192, 64] },
    { number: 3, color: [224, 192, 32] },
    { number: 4, color: [32, 192, 192] },
  ];
  await expectPixels(page, first);
  // The crop is CSS-only, so a narrow viewport must not shift the sampled tile.
  await page.setViewportSize({ width: 520, height: 900 });
  await expectPixels(page, first);
  await page.getByRole("button", { name: "Preview group 2" }).click();
  for (const n of [21, 22]) await waitForImage(page, n);
  await expectPixels(page, [
    { number: 21, color: [192, 32, 192] },
    { number: 22, color: [32, 64, 224] },
  ]);
  await page.getByRole("link", { name: "Page 22", exact: true }).click();
  await expect(page.getByTestId("reader-location")).toHaveText("/read/123/fixture?p=21");
});

test("failed previews retry from their own tile without leaving the link", async ({ page }) => {
  const calls = { retry: 0, broken: 0 };
  // The first request for each synthetic URL fails in the way the real image
  // server can fail: no connection, and a body that is not an image.
  await page.route("**/e2e/fixtures/retry-sprite.png", async (route) => {
    calls.retry += 1;
    if (calls.retry === 1) return route.abort("connectionrefused");
    return route.fulfill({ body: spritePng, contentType: "image/png", headers: { "cache-control": "no-store" } });
  });
  await page.route("**/e2e/fixtures/broken-sprite.png", async (route) => {
    calls.broken += 1;
    if (calls.broken === 1) return route.fulfill({ body: "<html>not an image</html>", contentType: "text/html" });
    return route.fulfill({ body: spritePng, contentType: "image/png", headers: { "cache-control": "no-store" } });
  });

  await page.goto("/e2e/fixtures/preview-sprites.html");
  await expect(page.getByRole("button", { name: "Retry loading Page 5" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry loading Page 6" })).toBeVisible();

  // Retry is a button inside a preview link: it must not navigate.
  await page.getByRole("button", { name: "Retry loading Page 5" }).click();
  await waitForImage(page, 5);
  await expectPixels(page, [{ number: 5, color: [224, 32, 32] }]);
  await expect(page.getByTestId("reader-location")).toHaveCount(0);
  expect(calls.retry).toBe(2);

  await page.getByRole("button", { name: "Retry loading Page 6" }).click();
  await waitForImage(page, 6);
  await expectPixels(page, [{ number: 6, color: [224, 32, 32] }]);
  expect(calls.broken).toBe(2);
});
