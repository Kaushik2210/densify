// Inline stroke icons (one family: 24px grid, 2px stroke, round joins).
type P = { className?: string };
const base = {
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 2,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true,
};

export const UploadIcon = ({ className = "size-5" }: P) => (
  <svg {...base} className={className}>
    <path d="M12 15V4M7 9l5-5 5 5M4 15v4a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-4" />
  </svg>
);
export const DownloadIcon = ({ className = "size-5" }: P) => (
  <svg {...base} className={className}>
    <path d="M12 4v11M7 10l5 5 5-5M4 15v4a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-4" />
  </svg>
);
export const CheckIcon = ({ className = "size-4" }: P) => (
  <svg {...base} className={className}>
    <path d="m5 12 5 5 9-10" />
  </svg>
);
export const MinusIcon = ({ className = "size-4" }: P) => (
  <svg {...base} className={className}>
    <path d="M6 12h12" />
  </svg>
);
export const AlertIcon = ({ className = "size-4" }: P) => (
  <svg {...base} className={className}>
    <path d="M12 9v4M12 17h.01M10.3 3.9 2.4 18a2 2 0 0 0 1.7 3h15.8a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z" />
  </svg>
);
export const XIcon = ({ className = "size-4" }: P) => (
  <svg {...base} className={className}>
    <path d="M6 6l12 12M18 6 6 18" />
  </svg>
);
export const ClockIcon = ({ className = "size-4" }: P) => (
  <svg {...base} className={className}>
    <circle cx="12" cy="12" r="8" />
    <path d="M12 8v4l2.5 2.5" />
  </svg>
);
export const Spinner = ({ className = "size-4" }: P) => (
  <svg {...base} className={`spinner ${className}`}>
    <path d="M12 3a9 9 0 1 0 9 9" />
  </svg>
);
