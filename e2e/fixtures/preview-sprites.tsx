import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { PreviewPager } from "../../src/components/gallery/preview-pager";
import { I18nProvider } from "../../src/lib/i18n";
import "../../src/index.css";

// Synthetic business data. The same production component is mounted in both
// Playwright and the real Tauri WebKit view; only these IPC responses are faked.
const existingInternals = (window as unknown as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__;
const realTauri = !!existingInternals && Object.getOwnPropertyDescriptor(existingInternals, "invoke")?.writable === false;
// Tauri protects its IPC object from replacement. In that case use the real
// image command with local synthetic PNGs, and seed only preview business data.
const sprite = realTauri ? `${location.origin}/e2e/fixtures/preview-sprite.png` : "https://synthetic.invalid/sprite";
const retry = realTauri ? sprite : "https://synthetic.invalid/retry";
const broken = realTauri ? sprite : "https://synthetic.invalid/broken";
const large = realTauri ? `${location.origin}/e2e/fixtures/preview-large.png` : "https://synthetic.invalid/large";
const first = { gid: 123, total: 2, previews: [
  { index: 0, thumb: sprite, width: 100, height: 100, xOffset: 0, yOffset: 0 },
  { index: 1, thumb: sprite, width: 80, height: 120, xOffset: 100, yOffset: 0 },
  { index: 2, thumb: sprite, width: 120, height: 100, xOffset: 0, yOffset: 120 },
  { index: 3, thumb: large, width: 0, height: 0, xOffset: 0, yOffset: 0 },
  { index: 4, thumb: retry, width: 100, height: 100, xOffset: 0, yOffset: 0 },
  { index: 5, thumb: broken, width: 100, height: 100, xOffset: 0, yOffset: 0 },
] };
const second = { gid: 123, total: 2, previews: [
  { index: 20, thumb: sprite, width: 80, height: 100, xOffset: 120, yOffset: 120 },
  { index: 21, thumb: sprite, width: 120, height: 80, xOffset: 180, yOffset: 0 },
] };
const fixture = { calls: {} as Record<string, number>, groups: [] as number[], release: () => {} };
const initialFailure = new Promise<void>((resolve) => { fixture.release = resolve; });
const win = window as unknown as { __TAURI_INTERNALS__?: { invoke: unknown }; __spriteFixture: typeof fixture };
win.__spriteFixture = fixture;
const internals = win.__TAURI_INTERNALS__ ?? { invoke: null };
if (!realTauri) internals.invoke = async (command: string, args: { url?: string; index?: number } = {}) => {
  if (command === "get_preview_set") {
    fixture.groups.push(args.index!);
    return args.index === 0 ? first : second;
  }
  if (command === "get_image") {
    const url = args.url!;
    fixture.calls[url] = (fixture.calls[url] ?? 0) + 1;
    if (url === retry && fixture.calls[url] === 1) {
      await initialFailure;
      throw new Error("Synthetic image failure");
    }
    if (url === broken && fixture.calls[url] === 1) return "/e2e/fixtures/missing-synthetic.png";
    return url === large ? "/e2e/fixtures/preview-large.svg" : "/e2e/fixtures/preview-sprite.svg";
  }
  throw new Error(`Unexpected fixture IPC: ${command}`);
};
if (!realTauri) win.__TAURI_INTERNALS__ = internals;

function Reader() {
  const location = useLocation();
  return <div data-testid="reader-location">{location.pathname + location.search}</div>;
}

const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false, staleTime: realTauri ? Infinity : 0 } } });
if (realTauri) {
  queryClient.setQueryData(["preview-set", 123, 0], first);
  queryClient.setQueryData(["preview-set", 123, 1], second);
}
createRoot(document.getElementById("root")!).render(
  <QueryClientProvider client={queryClient}>
    <I18nProvider>
      <MemoryRouter initialEntries={["/"]}>
        <Routes>
          <Route path="/" element={<PreviewPager gid={123} token="fixture" total={40} initial={first} />} />
          <Route path="/read/:gid/:token" element={<Reader />} />
        </Routes>
      </MemoryRouter>
    </I18nProvider>
  </QueryClientProvider>,
);
