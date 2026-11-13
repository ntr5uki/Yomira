import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { getImage } from "../../lib/api";
import { useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";

/**
 * Image that resolves its `src` through the backend image cache. In the app,
 * `getImage` returns a loopback HTTP URL served from the Rust-side
 * cache; in the browser demo the (data-URL) mock passes through untouched.
 * The resolved URL mapping is cached app-wide by react-query, so galleries
 * rendering the same thumb more than once resolve only once.
 */
export function CachedImage({
  url,
  alt = "",
  className,
  style,
  loading = "lazy",
  referrerPolicy,
  crop,
  placeholderAspectRatio,
}: {
  url: string;
  alt?: string;
  className?: string;
  style?: React.CSSProperties;
  loading?: "lazy" | "eager";
  referrerPolicy?: React.ImgHTMLAttributes<HTMLImageElement>["referrerPolicy"];
  crop?: { width: number; height: number; xOffset: number; yOffset: number };
  placeholderAspectRatio?: string;
}) {
  const t = useT();
  const [loadedImage, setLoadedImage] = useState<{ src: string; width: number } | null>(null);
  const [failedImage, setFailedImage] = useState<string | null>(null);
  const query = useQuery({
    queryKey: ["image-url", url],
    queryFn: () => getImage(url),
    staleTime: Infinity,
    retry: false,
  });

  const placeholderStyle = {
    ...style,
    aspectRatio: crop ? `${crop.width} / ${crop.height}` : style?.aspectRatio ?? placeholderAspectRatio,
  };

  if (query.isPending) {
    return <div role="img" aria-label={alt} className={cn("animate-pulse bg-surface-2", className)} style={placeholderStyle} />;
  }

  if (query.isError || (crop && failedImage === query.data)) {
    return (
      <div
        role="img"
        aria-label={alt}
        className={cn("flex items-center justify-center bg-surface-2", className)}
        style={placeholderStyle}
      >
        <button
          onClick={(event) => {
            // Preview thumbnails are links: retry should never navigate.
            event.preventDefault();
            event.stopPropagation();
            setFailedImage(null);
            void query.refetch();
          }}
          aria-label={t("image.retryAria", { name: alt || t("image.fallback") })}
          title={query.error instanceof Error ? query.error.message : t("image.retryTitle")}
          className="rounded-full p-1.5 text-faint-foreground transition-colors hover:bg-surface hover:text-foreground"
        >
          <RotateCw size={15} strokeWidth={1.75} />
        </button>
      </div>
    );
  }

  if (crop) {
    // Scale the decoded image by the crop's width, then position it in a
    // fixed-aspect viewport. This also handles the first tile at (0, 0).
    // Natural dimensions are read once on load; resizing needs only CSS.
    const naturalWidth = loadedImage?.src === query.data ? loadedImage.width : 0;
    return (
      <div className={cn("relative overflow-hidden", className)} style={placeholderStyle}>
        <img
          src={query.data}
          alt={alt}
          loading={loading}
          decoding="async"
          draggable={false}
          referrerPolicy={referrerPolicy}
          onLoad={(event) => setLoadedImage({ src: query.data, width: event.currentTarget.naturalWidth })}
          onError={() => setFailedImage(query.data)}
          style={{
            position: "absolute",
            // Keep the unresolved lazy image inside the viewport; WebKit may
            // never load a zero-width image positioned outside its crop.
            left: naturalWidth ? `${-100 * crop.xOffset / crop.width}%` : "0%",
            top: naturalWidth ? `${-100 * crop.yOffset / crop.height}%` : "0%",
            width: naturalWidth ? `${100 * naturalWidth / crop.width}%` : "100%",
            height: "auto",
            maxWidth: "none",
            visibility: naturalWidth ? "visible" : "hidden",
          }}
        />
      </div>
    );
  }

  return (
    <img
      src={query.data}
      alt={alt}
      loading={loading}
      decoding="async"
      draggable={false}
      referrerPolicy={referrerPolicy}
      className={className}
      style={style}
    />
  );
}
