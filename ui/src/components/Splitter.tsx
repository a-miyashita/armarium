// A bar that the user drags to change the size of two panes.
export function Splitter({ onDrag, vertical }: { onDrag: (delta: number) => void; vertical: boolean }) {
  return (
    <div
      className={vertical ? "splitter-v" : "splitter-h"}
      role="separator"
      aria-orientation={vertical ? "vertical" : "horizontal"}
      onMouseDown={(e) => {
        e.preventDefault();
        let last = vertical ? e.clientX : e.clientY;
        const move = (ev: MouseEvent) => {
          const now = vertical ? ev.clientX : ev.clientY;
          onDrag(now - last);
          last = now;
        };
        const up = () => {
          window.removeEventListener("mousemove", move);
          window.removeEventListener("mouseup", up);
        };
        window.addEventListener("mousemove", move);
        window.addEventListener("mouseup", up);
      }}
    />
  );
}
