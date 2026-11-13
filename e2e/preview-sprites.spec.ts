import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";

test.use({ locale: "en-US" });

// Read actual rendered screenshot pixels, not image styles or DOM geometry alone.
async function samplePages(page: Page, pages: { number: number; ratio: number }[]) {
  const points: number[][] = [];
  for (const item of pages) {
    const box = await page.getByRole("link", { name: `Page ${item.number}`, exact: true }).boundingBox();
    if (!box) throw new Error(`Missing page ${item.number}`);
    for (const [x, y] of [[0.25, 0.25], [0.5, 0.5], [0.75, 0.75]]) {
      points.push([Math.round(box.x + box.width * x), Math.round(box.y + box.width * item.ratio * y)]);
    }
  }
  const png = await page.screenshot();
  const python = `import io,json,sys\nfrom PIL import Image\nim=Image.open(io.BytesIO(sys.stdin.buffer.read())).convert('RGB')\nprint(json.dumps([im.getpixel(tuple(p)) for p in json.loads(sys.argv[1])]))`;
  return JSON.parse(execFileSync("/usr/bin/python3", ["-c", python, JSON.stringify(points)], { input: png }).toString()) as number[][];
}

async function expectPixels(page: Page, items: { number: number; ratio: number; color: number[] }[]) {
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
    { number: 1, ratio: 1, color: [224, 32, 32] },
    { number: 2, ratio: 1.5, color: [32, 192, 64] },
    { number: 3, ratio: 100 / 120, color: [224, 192, 32] },
    { number: 4, ratio: 1.5, color: [32, 192, 192] },
  ];
  await expectPixels(page, first);
  await page.setViewportSize({ width: 520, height: 900 });
  await expectPixels(page, first);
  expect(await page.evaluate(() => (window as any).__spriteFixture.calls["https://synthetic.invalid/sprite"])).toBe(1);
  await page.getByRole("button", { name: "Preview group 2" }).click();
  for (const n of [21, 22]) await waitForImage(page, n);
  await expectPixels(page, [
    { number: 21, ratio: 1.25, color: [192, 32, 192] },
    { number: 22, ratio: 80 / 120, color: [32, 64, 224] },
  ]);
  expect(await page.evaluate(() => (window as any).__spriteFixture.groups)).toContain(1);
  await page.getByRole("link", { name: "Page 22", exact: true }).click();
  await expect(page.getByTestId("reader-location")).toHaveText("/read/123/fixture?p=21");
});

test("pending and retry state remain usable inside a preview link", async ({ page }) => {
  await page.goto("/e2e/fixtures/preview-sprites.html");
  await expect(page.getByRole("img", { name: "Page 5" })).toBeVisible();
  await page.evaluate(() => (window as any).__spriteFixture.release());
  await page.getByRole("button", { name: "Retry loading Page 5" }).click();
  await waitForImage(page, 5);
  await expectPixels(page, [{ number: 5, ratio: 1, color: [224, 32, 32] }]);
  expect(await page.evaluate(() => (window as any).__spriteFixture.calls["https://synthetic.invalid/retry"])).toBe(2);
  // A successful IPC response can still point to an image that fails to decode.
  await page.getByRole("button", { name: "Retry loading Page 6" }).click();
  await waitForImage(page, 6);
  await expectPixels(page, [{ number: 6, ratio: 1, color: [224, 32, 32] }]);
  expect(await page.evaluate(() => (window as any).__spriteFixture.calls["https://synthetic.invalid/broken"])).toBe(2);
});
