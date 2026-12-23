// Gentle Shell: find in a browser card's page. The app runs this before each
// call (it does nothing when already loaded). `find(query, rgb)` highlights
// every case-insensitive literal occurrence of `query` in the page's text,
// goes to the first one and returns how many there are; `go(index)` makes
// another one current; `clear()` removes every highlight. The highlights are
// ranges painted with the CSS Custom Highlight API: the page's nodes are never
// touched, so a page that keeps a reference to one of its text nodes still
// updates what it shows.
(() => {
	if (window.__gentleFind) return;

	const ALL = "gentle-find";
	const CURRENT = "gentle-find-current";
	const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TEXTAREA", "SELECT", "OPTION", "SVG", "MARK"]);
	// Without the Highlight API (WebKit before Safari 17.2) matches are still
	// counted and scrolled to, just not painted.
	const paints = typeof Highlight === "function" && !!(window.CSS && CSS.highlights);
	const sheet = paints ? new CSSStyleSheet() : null;
	let ranges = [];
	let current = -1;

	function paint(rgb) {
		if (!paints) return;
		sheet.replaceSync(
			`::highlight(${ALL}) { background-color: rgba(${rgb},0.3); }\n` +
				`::highlight(${CURRENT}) { background-color: rgba(${rgb},0.85); }`,
		);
		if (!document.adoptedStyleSheets.includes(sheet)) {
			document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
		}
	}

	function clear() {
		if (paints) {
			CSS.highlights.delete(ALL);
			CSS.highlights.delete(CURRENT);
		}
		ranges = [];
		current = -1;
		return 0;
	}

	// Text the person can see: not in scripts, styles, form controls or
	// editors, and in an element that is laid out.
	function searchable(node) {
		const parent = node.parentElement;
		if (!parent || parent.isContentEditable) return false;
		for (let el = parent; el; el = el.parentElement) {
			if (SKIP.has(el.tagName.toUpperCase())) return false;
		}
		return parent.getClientRects().length > 0;
	}

	function find(query, color) {
		clear();
		if (!query || !document.body) return 0;
		// Literal text, ignoring case, as the app's other views find it.
		const pattern = new RegExp(query.replace(/[\\^$.*+?()[\]{}|\/]/g, "\\$&"), "giu");
		const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
		for (let node = walker.nextNode(); node; node = walker.nextNode()) {
			if (!node.nodeValue || !searchable(node)) continue;
			const text = node.nodeValue;
			pattern.lastIndex = 0;
			for (let m = pattern.exec(text); m; m = pattern.exec(text)) {
				const range = document.createRange();
				range.setStart(node, m.index);
				range.setEnd(node, m.index + m[0].length);
				ranges.push(range);
			}
		}
		if (paints && ranges.length) {
			paint(color);
			CSS.highlights.set(ALL, new Highlight(...ranges));
			CSS.highlights.set(CURRENT, new Highlight());
		}
		go(0);
		return ranges.length;
	}

	// Center `range` in the page: its element first (which also scrolls any
	// container it is in), then the page itself when the match is still out
	// of sight (a long paragraph).
	function reveal(range) {
		range.startContainer.parentElement?.scrollIntoView({ block: "center", inline: "nearest" });
		const box = range.getBoundingClientRect();
		if (box.top < 0 || box.bottom > window.innerHeight) {
			window.scrollBy(0, box.top + box.height / 2 - window.innerHeight / 2);
		}
	}

	function go(index) {
		const all = paints ? CSS.highlights.get(ALL) : null;
		const strong = paints ? CSS.highlights.get(CURRENT) : null;
		if (current >= 0 && ranges[current] && all && strong) {
			strong.delete(ranges[current]);
			all.add(ranges[current]);
		}
		current = index >= 0 && index < ranges.length ? index : -1;
		const range = ranges[current];
		// No such match in the page now (it navigated or redrew): -1.
		if (!range || range.collapsed || !range.startContainer.isConnected) return -1;
		if (all && strong) {
			all.delete(range);
			strong.add(range);
		}
		reveal(range);
		return current;
	}

	window.__gentleFind = { find, go, clear };
})();
