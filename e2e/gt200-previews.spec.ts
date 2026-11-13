import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";

test.use({ locale: "en-US" });

// Slot colours baked into gt200-sprite.png: one colour per 200px slot.
const colors = [[20, 60, 200], [31, 67, 191], [42, 74, 182], [53, 81, 173], [64, 88, 164], [75, 95, 155], [86, 102, 146], [97, 109, 137], [108, 116, 128], [119, 123, 119], [130, 130, 110], [141, 137, 101], [152, 144, 92], [163, 151, 83], [174, 158, 74], [185, 165, 65], [196, 172, 56], [207, 179, 47], [218, 186, 38], [229, 193, 29]];
const slots = [[200,292], [200,292], [200,292], [200,200], [200,200], [200,292], [200,137], [200,137], [171,300], [171,300], [171,300], [171,300], [200,200], [200,292], [200,257], [200,156], [200,156], [200,200], [200,137], [200,114]];

async function tileColors(page: Page, indexes: number[]) {
  const points: number[][] = [];
  for (const i of indexes) {
    // The grid row is taller than a short tile, so sample the crop viewport
    // itself (the tile's inner element), not the stretched link box.
    const box = await page.getByRole("link", { name: `Page ${i + 1}`, exact: true }).locator("div").first().boundingBox();
    if (!box) throw new Error(`Missing page ${i + 1}`);
    points.push([Math.round(box.x + box.width / 2), Math.round(box.y + box.height / 2)]);
  }
  const png = await page.screenshot();
  const python = `import io,json,sys\nfrom PIL import Image\nim=Image.open(io.BytesIO(sys.stdin.buffer.read())).convert('RGB')\nprint(json.dumps([im.getpixel(tuple(p)) for p in json.loads(sys.argv[1])]))`;
  return JSON.parse(execFileSync("/usr/bin/python3", ["-c", python, JSON.stringify(points)], { input: png }).toString()) as number[][];
}

test("every gt200 slot renders its own page, not a shifted neighbour", async ({ page }) => {
  await page.goto("/e2e/gt200-previews.html");
  await expect.poll(async () => page.locator("img").first().evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0)).toBe(true);
  const indexes = [0, 3, 6, 8, 9, 13, 15, 19];
  const sampled = await tileColors(page, indexes);
  const expected = indexes.map((i) => colors[i]);
  expect(sampled).toEqual(expected);
});
