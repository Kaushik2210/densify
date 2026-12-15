"use client";
import { useRef, useState } from "react";
import { fromDataTransfer, fromFiles, type Picked } from "@/lib/collect";
import { UploadIcon } from "./Icons";

export function DropZone({ onFiles, compact }: { onFiles: (f: Picked[]) => void; compact: boolean }) {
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
        {compact ? "Drop more photos or folders here, or" : "Drop photos or folders here"}
      </p>
      <div className="flex flex-wrap justify-center gap-2">
        <button
          type="button"
          onClick={() => input.current?.click()}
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
      {!compact && (
        <p className="text-sm text-muted">
          JPEG, PNG, TIFF, BMP, WebP. Drop a <span className="font-mono">.jxl</span> made in exact mode to get the
          original JPEG back. Live Photos and Motion Photos are recognised and never split. You can also paste images.
        </p>
      )}
      <input
        ref={input}
        type="file"
        multiple
        hidden
        accept="image/jpeg,image/png,image/tiff,image/bmp,image/webp,image/jxl,.jxl,image/heic,image/heif,.heic,.heif,video/quicktime,.mov"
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
