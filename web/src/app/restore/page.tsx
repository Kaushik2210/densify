import type { Metadata } from "next";
import { Restorer } from "@/components/Restorer";

export const metadata: Metadata = {
  title: "Restore JPEGs — densify",
  description: "Turn exact-mode JPEG XL files back into the original JPEG, byte for byte, in your browser.",
};

export default function RestorePage() {
  return (
    <>
      <div className="mb-6 max-w-prose">
        <h1 className="text-2xl font-semibold tracking-tight">Get your original JPEGs back</h1>
        <p className="mt-2 text-muted">
          A JPEG that densify turned into JPEG XL in exact mode keeps everything needed to rebuild it: the same bytes,
          not just the same picture. Photos compressed in visual mode can&apos;t be restored; open them as they are.
        </p>
      </div>
      <Restorer />
    </>
  );
}
