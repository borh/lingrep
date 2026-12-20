import { t, onLocaleChange } from "./i18n.js";

type Edge = [number, number, number];
interface Analysis {
  names: string[];
  features: string[];
  values: number[][];
  fit: { links: Edge[]; branches: Edge[]; selected: number[]; persistence: number[]; size: number };
}
interface Branch {
  members: number[];
  children: Branch[];
  distance: number;
  cluster?: number;
}

function hierarchy({ names, fit }: Analysis, full: boolean): Branch {
  const n = names.length;
  const points = names.map((_, i): Branch => ({ members: [i], children: [], distance: 0 }));
  if (full) {
    // Link endpoints are union-find representatives, not internal node IDs.
    let root = points[0];
    for (const [i, j, distance] of fit.links) {
      const children = [points[i], points[j]];
      root = { children, distance, members: children.flatMap((c) => c.members) };
      for (const k of root.members) points[k] = root;
    }
    return root;
  }
  function visit(id: number): Branch {
    const edges = fit.branches.filter(([parent]) => parent === id);
    const children = edges.filter(([, child]) => child >= n).map(([, child]) => visit(child));
    const members = edges.filter(([, child]) => child < n).map(([, child]) => child);
    members.push(...children.flatMap((c) => c.members));
    return {
      members,
      children,
      distance: Math.min(...edges.map((e) => e[2])),
      cluster: fit.selected.indexOf(id) + 1,
    };
  }
  return visit(n);
}

function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  return el;
}
function svg<K extends keyof SVGElementTagNameMap>(tag: K, attrs: Record<string, number | string>) {
  const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, String(value));
  return el;
}
const fmt = (d: number) => Number(d.toPrecision(4)).toString();

class DensityTree extends HTMLElement {
  connectedCallback() {
    if (this.childElementCount) return;
    const data: Analysis = JSON.parse(this.dataset.tree!);
    const { fit, features, names, values } = data;
    const max = fit.links.at(-1)![2];
    const full = hierarchy(data, true);
    const condensed = hierarchy(data, false);
    const controls = element("div");
    controls.className = "cluster-controls";
    const mode = element("select");
    mode.setAttribute("aria-label", t("tree.branch"));
    mode.append(new Option(t("tree.condensed")), new Option(t("tree.full")));
    const label = element("label", t("tree.cut"));
    const slider = element("input");
    slider.type = "range";
    slider.min = "0";
    // Firefox can round a floating-point range value below the merge that it represents.
    const cuts = [...new Set([0, ...fit.links.map((edge) => edge[2])])];
    slider.max = String(cuts.length - 1);
    slider.dir = "rtl";
    slider.value = String(Math.floor(cuts.length / 2));
    const output = element("output");
    const reset = element("button", t("tree.reset"));
    reset.type = "button";
    reset.disabled = true;
    label.append(slider, output);
    controls.append(mode, label, reset);
    const plot = element("div");
    plot.className = "density-plot";
    const info = element("div");
    info.className = "density-info";
    const groups = element("div");
    groups.className = "density-partition";
    const hint = element("small", t("tree.hint"));
    const axis = element("small", fmt(max) + " ← " + t("tree.axis") + " → 0");
    this.append(controls, axis, plot, groups, info);
    const x = (d: number) => 2 + 53 * (1 - d / (max || 1)) + "%";
    const marker = svg("line", { y1: 0, y2: "100%", class: "density-cut" });
    function inspect(b: Branch) {
      plot.querySelector("[aria-pressed=true]")?.setAttribute("aria-pressed", "false");
      const title = element(
        "strong",
        (b.cluster
          ? t("style.cluster") +
            " " +
            b.cluster +
            " · " +
            t("tree.persistence") +
            " " +
            fmt(fit.persistence[b.cluster - 1]) +
            " · "
          : "") +
          t("tree.members") +
          " " +
          b.members.length +
          " · d = " +
          fmt(b.distance),
      );
      const members = element("div", b.members.map((i) => names[i]).join(" · "));
      const profile = element("details");
      const ranked = features.map((name, j) => ({
        name,
        value: b.members.reduce((sum, i) => sum + values[i][j], 0) / b.members.length,
      }));
      ranked.sort((a, b) => b.value - a.value);
      profile.append(element("summary", dataNormalized ? t("tree.normalized") : t("tree.profile")));
      for (const { name, value } of ranked)
        profile.append(element("div", name + " · " + (dataNormalized ? fmt(value * 100) + "%" : fmt(value))));
      info.replaceChildren(title, members, profile);
    }
    const dataNormalized = this.hasAttribute("data-normalized");
    function draw() {
      const canvas = svg("svg", { width: "100%", role: "group", "aria-label": mode.value });
      let row = 0;
      function visit(b: Branch, start: string): number {
        const y = 15 + row++ * 29;
        const end = x(b.distance);
        const g = svg("g", {
          tabindex: row === 1 ? 0 : -1,
          role: "button",
          "aria-pressed": "false",
          class: b.cluster ? "selected" : "",
        });
        const caption =
          b.members.length === 1
            ? names[b.members[0]]
            : (b.cluster ? "✓ #" + b.cluster + " · " : "") + "n=" + b.members.length + " · " + fmt(b.distance);
        g.setAttribute("aria-label", caption);
        g.append(
          svg("rect", { x: 0, y: y - 14, width: "100%", height: 28 }),
          svg("line", {
            x1: start,
            x2: end,
            y1: y,
            y2: y,
            "stroke-width": 2 + (13 * b.members.length) / names.length,
          }),
          svg("circle", { cx: end, cy: y, r: 3 }),
        );
        const text = svg("text", { x: "57%", y: y + 5 });
        text.textContent = caption;
        const title = svg("title", {});
        title.textContent = caption;
        g.append(title);
        g.append(text);
        g.onkeydown = (event) => {
          const direction = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
          if (direction) {
            event.preventDefault();
            const nodes = [...canvas.querySelectorAll("g")];
            nodes[nodes.indexOf(g) + direction]?.focus({ preventScroll: true });
          }
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            g.dispatchEvent(new MouseEvent("click"));
          }
        };
        // Firefox may scroll the SVG between press and release when it focuses a group.
        g.onmousedown = (event) => {
          if (event.button === 0) event.preventDefault();
        };
        g.onfocus = () => {
          canvas.querySelector('[tabindex="0"]')?.setAttribute("tabindex", "-1");
          g.setAttribute("tabindex", "0");
          if (y - 14 < plot.scrollTop) plot.scrollTop = y - 14;
          if (y + 14 > plot.scrollTop + plot.clientHeight) plot.scrollTop = y + 14 - plot.clientHeight;
        };
        g.onclick = () => {
          g.focus({ preventScroll: true });
          inspect(b);
          g.setAttribute("aria-pressed", "true");
        };
        canvas.append(g);
        for (const child of b.children) {
          const cy = visit(child, end);
          canvas.prepend(svg("line", { x1: end, x2: end, y1: y, y2: cy, class: "connector" }));
        }
        return y;
      }
      visit(mode.selectedIndex ? full : condensed, "2%");
      canvas.setAttribute("height", String(29 * row));
      canvas.append(marker);
      plot.replaceChildren(canvas);
      info.replaceChildren(hint);
    }
    function cut() {
      const d = cuts[slider.valueAsNumber];
      info.replaceChildren(hint);
      plot.querySelector("[aria-pressed=true]")?.setAttribute("aria-pressed", "false");
      output.value = fmt(d);
      slider.setAttribute("aria-valuetext", output.value);
      marker.setAttribute("x1", String(x(d)));
      marker.setAttribute("x2", String(x(d)));
      marker.style.display = "";
      reset.disabled = false;
      groups.replaceChildren(element("strong", t("tree.partition")));
      const noise: number[] = [];
      function add(b: Branch) {
        if (b.distance > d) return b.children.forEach(add);
        if (b.members.length < fit.size) {
          noise.push(...b.members);
          return;
        }
        const button = element("button", String(groups.childElementCount) + " · " + b.members.length);
        button.type = "button";
        button.onclick = () => inspect(b);
        groups.append(button);
      }
      add(full);
      const unassigned = element("button", t("style.noise") + " " + noise.length);
      unassigned.type = "button";
      unassigned.disabled = !noise.length;
      unassigned.onclick = () => inspect({ members: noise, children: [], distance: d });
      groups.append(unassigned);
    }
    reset.onclick = () => {
      groups.replaceChildren();
      marker.style.display = "none";
      reset.disabled = true;
      output.value = "—";
      slider.removeAttribute("aria-valuetext");
      plot.querySelector("[aria-pressed=true]")?.setAttribute("aria-pressed", "false");
      info.replaceChildren(hint);
    };
    mode.onchange = draw;
    slider.oninput = cut;
    slider.onclick = () => {
      if (reset.disabled) cut();
    };
    draw();
    marker.style.display = "none";
    output.value = "—";
  }
}
customElements.define("density-tree", DensityTree);
onLocaleChange(() => {
  for (const tree of document.querySelectorAll<DensityTree>("density-tree")) {
    tree.replaceChildren();
    tree.connectedCallback();
  }
});

function pointEvent(event: Event) {
  const point =
    event.target instanceof Element && event.target.closest<SVGGElement>(".correspondence-plot g[role=button]");
  if (!point) return;
  const figure = point.closest("figure")!;
  const points = [...figure.querySelectorAll<SVGGElement>("g[role=button]")];
  if (event instanceof KeyboardEvent && ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) {
    event.preventDefault();
    const step = ["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : -1;
    points[(points.indexOf(point) + step + points.length) % points.length].focus();
    return;
  }
  const leaving = event.type === "pointerout" || event.type === "focusout";
  if (leaving && !point.classList.contains("active")) return;
  const active = leaving ? figure.querySelector("g:focus-visible") : point;
  for (const p of points) {
    p.classList.toggle("active", p === active);
    if (event.type === "focusin" || event.type === "click") p.tabIndex = p === point ? 0 : -1;
  }
  figure.querySelector("output")!.textContent = active?.getAttribute("aria-label") ?? "";
}
for (const event of ["pointerover", "pointerout", "focusin", "focusout", "click", "keydown"])
  document.addEventListener(event, pointEvent);
