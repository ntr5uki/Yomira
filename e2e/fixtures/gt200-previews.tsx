import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { PreviewPager } from "../../src/components/gallery/preview-pager";
import { I18nProvider } from "../../src/lib/i18n";
import "../../src/index.css";

// Real E-H "gt200" sprite geometry: one 4000x300 image, 20 slots of 200px pitch,
// each slot's declared width/height is the content box inside the slot.
const sprite = "/e2e/fixtures/gt200-sprite.png";
const first = {
  gid: 4325759,
  total: 1,
  previews: [
    { index: 0, thumb: sprite, width: 200, height: 292, xOffset: 0, yOffset: 0 },
    { index: 1, thumb: sprite, width: 200, height: 292, xOffset: 200, yOffset: 0 },
    { index: 2, thumb: sprite, width: 200, height: 292, xOffset: 400, yOffset: 0 },
    { index: 3, thumb: sprite, width: 200, height: 200, xOffset: 600, yOffset: 0 },
    { index: 4, thumb: sprite, width: 200, height: 200, xOffset: 800, yOffset: 0 },
    { index: 5, thumb: sprite, width: 200, height: 292, xOffset: 1000, yOffset: 0 },
    { index: 6, thumb: sprite, width: 200, height: 137, xOffset: 1200, yOffset: 0 },
    { index: 7, thumb: sprite, width: 200, height: 137, xOffset: 1400, yOffset: 0 },
    { index: 8, thumb: sprite, width: 171, height: 300, xOffset: 1600, yOffset: 0 },
    { index: 9, thumb: sprite, width: 171, height: 300, xOffset: 1800, yOffset: 0 },
    { index: 10, thumb: sprite, width: 171, height: 300, xOffset: 2000, yOffset: 0 },
    { index: 11, thumb: sprite, width: 171, height: 300, xOffset: 2200, yOffset: 0 },
    { index: 12, thumb: sprite, width: 200, height: 200, xOffset: 2400, yOffset: 0 },
    { index: 13, thumb: sprite, width: 200, height: 292, xOffset: 2600, yOffset: 0 },
    { index: 14, thumb: sprite, width: 200, height: 257, xOffset: 2800, yOffset: 0 },
    { index: 15, thumb: sprite, width: 200, height: 156, xOffset: 3000, yOffset: 0 },
    { index: 16, thumb: sprite, width: 200, height: 156, xOffset: 3200, yOffset: 0 },
    { index: 17, thumb: sprite, width: 200, height: 200, xOffset: 3400, yOffset: 0 },
    { index: 18, thumb: sprite, width: 200, height: 137, xOffset: 3600, yOffset: 0 },
    { index: 19, thumb: sprite, width: 200, height: 114, xOffset: 3800, yOffset: 0 },
  ],
};

const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
queryClient.setQueryData(["preview-set", 4325759, 0], first);
document.title = "gt200 previews";

createRoot(document.getElementById("root")!).render(
  <QueryClientProvider client={queryClient}>
    <I18nProvider>
      <MemoryRouter initialEntries={["/"]}>
        <PreviewPager gid={4325759} token="fixture" total={187} initial={first} />
      </MemoryRouter>
    </I18nProvider>
  </QueryClientProvider>,
);
