import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { PreviewPager } from "../../src/components/gallery/preview-pager";
import { I18nProvider } from "../../src/lib/i18n";
import "../../src/index.css";

// Synthetic business data. Thumbnails are served URLs the spec provides or
// intercepts, so the production crop path runs with no image IPC: the browser
// owns fetching, deduplication and caching, exactly as in the Tauri build.
const sprite = "/e2e/fixtures/preview-sprite.png";
const retry = "/e2e/fixtures/retry-sprite.png";
const broken = "/e2e/fixtures/broken-sprite.png";
const large = "/e2e/fixtures/preview-large.png";

const first = {
  gid: 123,
  total: 2,
  previews: [
    { index: 0, thumb: sprite, width: 100, height: 100, xOffset: 0, yOffset: 0 },
    { index: 1, thumb: sprite, width: 80, height: 120, xOffset: 100, yOffset: 0 },
    { index: 2, thumb: sprite, width: 120, height: 100, xOffset: 0, yOffset: 120 },
    // A standalone thumbnail reports 0x0: no crop, the whole image shows.
    { index: 3, thumb: large, width: 0, height: 0, xOffset: 0, yOffset: 0 },
    { index: 4, thumb: retry, width: 100, height: 100, xOffset: 0, yOffset: 0 },
    { index: 5, thumb: broken, width: 100, height: 100, xOffset: 0, yOffset: 0 },
  ],
};
const second = {
  gid: 123,
  total: 2,
  previews: [
    { index: 20, thumb: sprite, width: 80, height: 100, xOffset: 120, yOffset: 120 },
    { index: 21, thumb: sprite, width: 120, height: 80, xOffset: 180, yOffset: 0 },
  ],
};

function Reader() {
  const location = useLocation();
  return <div data-testid="reader-location">{location.pathname + location.search}</div>;
}

// Both preview pages are seeded: paging is a cache hit, so this fixture never
// needs an IPC fake and stays a browser-only fixture (`isTauri()` is false).
const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false, staleTime: Infinity } },
});
queryClient.setQueryData(["preview-set", 123, 0], first);
queryClient.setQueryData(["preview-set", 123, 1], second);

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
