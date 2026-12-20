const stopTracking = new WeakMap<HTMLElement, () => void>();

export function positionPassage(body: HTMLElement, path = "") {
  stopTracking.get(body)?.();
  const toolbar = body.querySelector<HTMLElement>(".reading-toolbar");
  if (!toolbar) return;
  const query = new URL(path, location.href).searchParams;
  const earlier = query.has("before"), later = query.has("start") && query.has("overlap");
  const jump = body.querySelector<HTMLButtonElement>("[data-reading-selected]");
  const hit = body.querySelector<HTMLElement>("mark") ?? body.querySelector<HTMLElement>(".reading-sentence-selected");
  if (jump) jump.hidden = !!hit;
  const sentences = body.querySelectorAll<HTMLElement>("[data-reading-sentence], [data-reading-excluded]");
  const target = earlier ? sentences[sentences.length - 1] : later ? sentences[0] : hit;
  const scope = "[data-reading-scope][aria-pressed=true]";
  const control = earlier ? "[data-reading-previous]" : later ? "[data-reading-next]" :
    query.has("start") ? "[data-reading-context]" : scope;
  const button = body.querySelector<HTMLElement>(control) ??
    toolbar.querySelector<HTMLElement>("[data-reading-next], [data-reading-previous]") ?? toolbar.querySelector<HTMLElement>(scope);
  const scroller = body.closest(".reading-dialog") ? body : null;
  button?.focus({ preventScroll: true });
  const inset = () => toolbar.offsetHeight + (parseFloat(getComputedStyle(toolbar).top) || 0);
  const center = () => {
    if (!target || !sentences.length) return;
    const view = scroller?.getBoundingClientRect();
    const height = view?.height ?? innerHeight;
    const box = target.getBoundingClientRect();
    const offset = earlier ? box.top : later ? box.bottom : box.top + Math.min(box.height, height / 3) / 2;
    (scroller ?? window).scrollBy(0, offset - (view?.top ?? 0) - (height + inset()) / 2);
  };
  center();
  if (jump && hit) {
    const observer = new IntersectionObserver(([entry]) => {
      jump.hidden = entry.isIntersecting;
    }, { root: scroller, rootMargin: `-${inset()}px 0px 0px` });
    observer.observe(hit);
    let width = toolbar.clientWidth;
    const resize = new ResizeObserver(() => {
      if (!toolbar.isConnected) return stop();
      if (width !== toolbar.clientWidth && jump.hidden && target === hit) center();
      width = toolbar.clientWidth;
    });
    const stop = () => {
      resize.disconnect();
      observer.disconnect();
      stopTracking.delete(body);
    };
    resize.observe(toolbar);
    stopTracking.set(body, stop);
  }
}
