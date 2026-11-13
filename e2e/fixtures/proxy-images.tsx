import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { NetworkTab } from "../../src/components/settings/network-tab";
import { CachedImage } from "../../src/components/ui/cached-image";
import { ToastViewport } from "../../src/components/ui/toast";
import { I18nProvider } from "../../src/lib/i18n";
import "../../src/index.css";

// Mount the production components together to observe already-mounted image
// queries while settings are applied. Production navigation uses separate routes.
const queryClient = new QueryClient({
  defaultOptions: { queries: { refetchOnWindowFocus: false, retry: 1, staleTime: 30_000 } },
});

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
