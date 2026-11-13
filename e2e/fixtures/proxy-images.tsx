import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { NetworkTab } from "../../src/components/settings/network-tab";
import { CachedImage } from "../../src/components/ui/cached-image";
import { ToastViewport } from "../../src/components/ui/toast";
import { I18nProvider } from "../../src/lib/i18n";
import { initImageSource } from "../../src/lib/image-source";
import "../../src/index.css";

// Mount the production components together to observe already-mounted images
// while settings are applied. Only the settings and address IPC is faked; the
// images are served URLs the spec intercepts, so the retry path under test is
// the production one.
const fixture = { saveAttempts: 0, proxyApplied: false };
(window as unknown as { __proxyFixture: typeof fixture }).__proxyFixture = fixture;

const config = {
  site: "e",
  proxyType: "none",
  proxyHost: "",
  proxyPort: 0,
  dohEnabled: false,
  hosts: {},
  imageCacheSizeMb: 500,
  thumbResolution: 0,
  imageResolution: "a",
  fixThumbUrl: true,
};

(window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
  invoke: async (command: string, args: { config?: typeof config } = {}) => {
    switch (command) {
      case "image_base_url":
        return `${location.origin}/fixture-images`;
      case "get_network_config":
        return { ...config };
      case "set_network_config":
        fixture.saveAttempts += 1;
        if (args.config?.proxyHost === "failed.local") throw new Error("Synthetic settings failure");
        fixture.proxyApplied =
          args.config?.proxyType === "socks5" && args.config.proxyHost === "127.0.0.1" && args.config.proxyPort === 7890;
        if (!fixture.proxyApplied) throw new Error("Unexpected proxy settings");
        return args.config;
      default:
        throw new Error(`Unexpected IPC command: ${command}`);
    }
  },
};

const queryClient = new QueryClient({
  defaultOptions: { queries: { refetchOnWindowFocus: false, retry: 1, staleTime: 30_000 } },
});

void initImageSource().then(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <QueryClientProvider client={queryClient}>
        <I18nProvider>
          <div>
            <CachedImage url="https://images.invalid/cover.png" alt="Cover" loading="eager" />
            <CachedImage url="https://images.invalid/preview.png" alt="Preview" loading="eager" />
            <CachedImage url="https://images.invalid/cached.png" alt="Cached" loading="eager" />
          </div>
          <NetworkTab />
          <ToastViewport />
        </I18nProvider>
      </QueryClientProvider>
    </StrictMode>,
  );
});
