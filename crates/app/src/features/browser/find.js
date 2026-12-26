// Gentle Shell: find in a browser card's page. The app runs this before each
// call (it does nothing when already loaded). `find(query, rgb)` highlights
// every case-insensitive literal occurrence of `query` in the page's text
// (in text that reads on across inline elements too, never across blocks),
// goes to the first one and returns how many there are; `go(index)` makes
// another one current; `clear()` removes every highlight. The highlights are
// ranges painted with the CSS Custom Highlight API: the page's nodes are never
// touched, so a page that keeps a reference to one of its text nodes still
// updates what it shows.
(() => {
	if (window.__gentleFind) return;

	const ALL = "gentle-find";
	const CURRENT = "gentle-find-current";
	const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TEXTAREA", "SELECT", "OPTION", "SVG"]);
	// Inline elements that show something other than text, or end the line.
	const BREAK = new Set(["BR", "IMG", "PICTURE", "VIDEO", "AUDIO", "CANVAS", "IFRAME", "OBJECT", "EMBED"]);
	// Without the Highlight API (WebKit before Safari 17.2) matches are still
	// counted and scrolled to, just not painted.
	const paints = typeof Highlight === "function" && !!(window.CSS && CSS.highlights);
	const sheet = paints ? new CSSStyleSheet() : null;
	let ranges = [];
	// The text each range had when it was found.
	let words = [];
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
		words = [];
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

	function inline(el) {
		const { display } = getComputedStyle(el);
		return display === "inline" || display === "contents";
	}

	// The page's text in runs that read on without a break, each a list of
	// text nodes: a block's edge, a line break, a picture or text that isn't
	// searchable ends one.
	function runs() {
		const all = [];
		let run = null;
		let block = null;
		const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
		for (let node = walker.nextNode(); node; node = walker.nextNode()) {
			if (node.nodeType === Node.ELEMENT_NODE) {
				const tag = node.tagName.toUpperCase();
				if (SKIP.has(tag) || BREAK.has(tag) || !inline(node)) run = null;
				continue;
			}
			if (!node.nodeValue) continue;
			if (!searchable(node)) {
				run = null;
				continue;
			}
			// Text after a block is in another one than the text within it.
			let within = node.parentElement;
			while (within !== document.body && inline(within)) within = within.parentElement;
			if (!run || within !== block) {
				run = [];
				all.push(run);
				block = within;
			}
			run.push(node);
		}
		return all;
	}

	function find(query, color) {
		clear();
		if (!query || !document.body) return 0;
		// Literal text, ignoring case, as the app's other views find it.
		const pattern = new RegExp(query.replace(/[\\^$.*+?()[\]{}|\/]/g, "\\$&"), "giu");
		for (const run of runs()) {
			const text = run.map((node) => node.nodeValue).join("");
			// The node the search is at and where its text starts in the run's.
			let at = 0;
			let start = 0;
			// The match edge at `offset`, which is past the last one asked for:
			// in the node that holds the character before it when `end`.
			const edge = (offset, end) => {
				while (offset > start + run[at].length || (!end && offset === start + run[at].length)) {
					start += run[at].length;
					at += 1;
				}
				return [run[at], offset - start];
			};
			for (const m of text.matchAll(pattern)) {
				const range = document.createRange();
				range.setStart(...edge(m.index, false));
				range.setEnd(...edge(m.index + m[0].length, true));
				ranges.push(range);
				words.push(m[0]);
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

	// How far to scroll for `low`..`high` to be in the middle of
	// `from`..`to`; not at all when it is already inside.
	function off(low, high, from, to) {
		return low >= from && high <= to ? 0 : (low + high - from - to) / 2;
	}

	// Center `range` in the page: its element first, then, as the element can
	// be larger than what shows of it (a long paragraph, a log in its own
	// scroll area), whatever still clips the match itself, inside out.
	function reveal(range) {
		const parent = range.startContainer.parentElement;
		parent.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
		const root = document.scrollingElement;
		for (let el = parent; el && el !== root && el !== document.documentElement; el = el.parentElement) {
			// Only a scroll container moves; the rest ignore it.
			if (el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth) continue;
			const box = range.getBoundingClientRect();
			const port = el.getBoundingClientRect();
			const left = port.left + el.clientLeft;
			const top = port.top + el.clientTop;
			el.scrollBy({
				left: off(box.left, box.right, left, left + el.clientWidth),
				top: off(box.top, box.bottom, top, top + el.clientHeight),
				behavior: "instant",
			});
		}
		const box = range.getBoundingClientRect();
		window.scrollBy({
			left: off(box.left, box.right, 0, window.innerWidth),
			top: off(box.top, box.bottom, 0, window.innerHeight),
			behavior: "instant",
		});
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
		if (!range || range.toString() !== words[current] || !range.startContainer.isConnected) return -1;
		if (all && strong) {
			all.delete(range);
			strong.add(range);
		}
		reveal(range);
		return current;
	}

	window.__gentleFind = { find, go, clear };
})();
