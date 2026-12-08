
import { useLayoutEffect, useRef, type ReactNode } from "react";

export function Overlay({ label, variant, close, children }: {
  label: string;
  variant: "spotlight" | "danger" | "dialog";
  close(): void;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);
  return (
    <dialog className={"overlay overlay-" + variant} aria-label={label} ref={dialog} data-chrome
      onClick={event => { if (event.target === event.currentTarget) close(); }}
      onCancel={event => { event.preventDefault(); close(); }}>
      <div className="overlay-panel">{children}</div>
    </dialog>
  );
}
