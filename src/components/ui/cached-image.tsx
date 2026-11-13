import { useEffect, useRef, useState } from "react";
import { RotateCw } from "lucide-react";
import { imageSrc, subscribeServedImages } from "../../lib/image-source";
import { useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";

/**
 * Image served through the backend's loopback image server. The `src` is
 * derived from the remote URL with no IPC, so the browser keeps its own
 * lazy-loading and request priorities and the backend fetches on first
 * request. Failures offer a retry, which remounts the element; error
 * responses are sent `no-store`, so the request actually repeats.
 *
 * `crop` turns the element into a fixed-aspect window over one tile of a
 * sprite sheet: the preview endpoints deliver one image plus a pixel origin.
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
  /** Sprite geometry: the tile's pixel box inside the source image. `frame`
   * makes the viewport that shape instead of the tile's own, with the tile
   * centred inside it, so a grid of mixed page sizes still lines up. */
  crop?: {
    width: number;
    height: number;
    xOffset: number;
    yOffset: number;
    frame?: { width: number; height: number };
  };
  placeholderAspectRatio?: string;
}) {
  const t = useT();
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState<string | null>(null);
  const [shown, setShown] = useState<string | null>(null);
  // Natural width of the decoded sprite, read once per load; position and
  // scale of the tile are then pure CSS, so resizing costs nothing.
  const [decoded, setDecoded] = useState<{ key: string; width: number } | null>(null);

  // A network configuration change retries this image only if it failed:
  // loaded images keep their element, so switching proxy refreshes nothing.
  const failedRef = useRef<string | null>(null);
  useEffect(() => {
    failedRef.current = failed;
  }, [failed]);
  useEffect(
    () =>
      subscribeServedImages(() => {
        if (failedRef.current === null) return;
        setFailed(null);
        setAttempt((n) => n + 1);
      }),
    [],
  );

  const src = imageSrc(url);
  const key = `${src ?? ""}#${attempt}`;
  // Viewport aspect: the frame when one is given, otherwise the tile itself.
  const frameAspect = crop ? (crop.frame ? crop.frame.height / crop.frame.width : crop.height / crop.width) : 1;
  const placeholderStyle = {
    ...style,
    aspectRatio: crop
      ? crop.frame
        ? `${crop.frame.width} / ${crop.frame.height}`
        : `${crop.width} / ${crop.height}`
      : style?.aspectRatio ?? placeholderAspectRatio,
  };
  const naturalWidth = crop && decoded?.key === key ? decoded.width : 0;
  // Source pixels per viewport width. Fitting the tile into the frame takes the
  // smaller of the two axes; without a frame the tile fills the width exactly.
  const scale = crop ? Math.min(1 / crop.width, frameAspect / crop.height) : 0;

  if (src === null || failed === key) {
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
            setFailed(null);
            setAttempt((n) => n + 1);
          }}
          aria-label={t("image.retryAria", { name: alt || t("image.fallback") })}
          title={t("image.retryTitle")}
          className="rounded-full p-1.5 text-faint-foreground transition-colors hover:bg-surface hover:text-foreground"
        >
          <RotateCw size={15} strokeWidth={1.75} />
        </button>
      </div>
    );
  }

  if (crop) {
    return (
      <div className={cn("relative overflow-hidden", className)} style={placeholderStyle}>
        <img
          key={key}
          src={src}
          alt={alt}
          loading={loading}
          decoding="async"
          draggable={false}
          referrerPolicy={referrerPolicy}
          onLoad={(event) => setDecoded({ key, width: event.currentTarget.naturalWidth })}
          onError={() => setFailed(key)}
          style={{
            position: "absolute",
            // Keep an unresolved lazy image inside the viewport; WebKit may
            // never load a zero-width image positioned outside its crop.
            left: naturalWidth ? `${100 * ((1 - crop.width * scale) / 2 - crop.xOffset * scale)}%` : "0%",
            top: naturalWidth
              ? `${(100 * ((frameAspect - crop.height * scale) / 2 - crop.yOffset * scale)) / frameAspect}%`
              : "0%",
            width: naturalWidth ? `${100 * naturalWidth * scale}%` : "100%",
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
      key={key}
      src={src}
      alt={alt}
      loading={loading}
      decoding="async"
      draggable={false}
      referrerPolicy={referrerPolicy}
      onLoad={() => setShown(key)}
      onError={() => setFailed(key)}
      className={cn(shown === key ? undefined : "animate-pulse bg-surface-2", className)}
      style={style}
    />
  );
}
