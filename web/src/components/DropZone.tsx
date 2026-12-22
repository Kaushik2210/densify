"use client";
import { useRef, useState } from "react";
import { fromDataTransfer, fromFiles, type Picked } from "@/lib/collect";
import { PHOTOS_ONLY } from "@/lib/site";
import { UploadIcon } from "./Icons";

const MEDIA = PHOTOS_ONLY
  ? "image/jpeg,image/png,image/tiff,image/bmp,image/webp,.tif,.tiff"
  : "image/*,video/*,.jxl,.heic,.heif,.mov,.mp4,.m4v,.mkv,.webm";

export function DropZone({
  onFiles,
  compact,
  title = PHOTOS_ONLY ? "Drop photos or whole folders here" : "Drop photos, videos or whole folders here",
  more = "Drop more files or folders here, or",
  hint = PHOTOS_ONLY ? (
    "JPEG, PNG, TIFF, BMP and WebP, compressed to JPEG XL in this browser. You can also paste images."
  ) : (
    <>
      Photos (JPEG, PNG, TIFF, BMP, WebP) are compressed in this browser. Videos, HEIC, Live Photos and Motion Photos go
      to your densify server once you press Start. Nothing happens until then. You can also paste images.
    </>
  ),
  accept = MEDIA,
}: {
  onFiles: (f: Picked[]) => void;
  compact: boolean;
  title?: string;
  more?: string;
  hint?: React.ReactNode;
  accept?: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  const folder = useRef<HTMLInputElement>(null);
  const [over, setOver] = useState(false);

  return (
    <div
      onDragOver={(e) => {
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
        setOver(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver(false);
      }}
      onDrop={async (e) => {
        e.preventDefault();
        setOver(false);
        onFiles(await fromDataTransfer(e.dataTransfer));
      }}
      className={`flex flex-col items-center justify-center gap-3 rounded-xl border-2 border-dashed text-center transition-colors ${
        over ? "border-accent bg-accent-soft" : "border-border-strong bg-surface"
      } ${compact ? "flex-row flex-wrap px-4 py-4" : "px-6 py-14"}`}
    >
      {!compact && <UploadIcon className="size-8 text-muted" />}
      <p className={compact ? "text-sm text-muted" : "text-base"}>
        {compact ? more : title}
      </p>
      <div className="flex flex-wrap justify-center gap-2">
        <button
          type="button"
          onClick={() => input.current?.click()}
          data-drop-primary
          className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md bg-accent px-4 text-sm font-medium text-accent-fg transition-colors hover:bg-accent-hover"
        >
          <UploadIcon className="size-4" />
          Choose files
        </button>
        <button
          type="button"
          onClick={() => folder.current?.click()}
          className="inline-flex min-h-11 cursor-pointer items-center rounded-md border border-border-strong bg-surface px-4 text-sm font-medium transition-colors hover:bg-surface-2"
        >
          Choose a folder
        </button>
      </div>
      {!compact && <p className="max-w-prose text-sm text-muted">{hint}</p>}
      <input
        ref={input}
        type="file"
        multiple
        hidden
        accept={accept}
        onChange={(e) => {
          if (e.target.files) onFiles(fromFiles(e.target.files));
          e.target.value = "";
        }}
      />
      <input
        ref={folder}
        type="file"
        hidden
        webkitdirectory=""
        onChange={(e) => {
          if (e.target.files) onFiles(fromFiles(e.target.files));
          e.target.value = "";
        }}
      />
    </div>
  );
}
