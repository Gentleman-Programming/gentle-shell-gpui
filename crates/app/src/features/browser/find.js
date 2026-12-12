// Gentle Shell: find in a browser card's page. The app runs this before each
// call (it does nothing when already loaded). `find(query, rgb)` marks every
// case-insensitive literal occurrence of `query` in the page's text, goes to
// the first one and returns how many there are; `go(index)` makes another one
// current; `clear()` removes every mark and joins the text back together.
(() => {
	if (window.__gentleFind) return;

	const ATTR = "data-gentle-find";
	const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TEXTAREA", "SELECT", "OPTION", "SVG", "MARK"]);
	let marks = [];
	let current = -1;
	let rgb = "0,0,0";

	function paint(mark, current) {
		mark.style.setProperty("background-color", `rgba(${rgb},${current ? 0.85 : 0.3})`, "important");
		mark.style.setProperty("color", "inherit", "important");
		mark.style.setProperty("border-radius", "2px", "important");
		mark.style.setProperty("outline", current ? `1px solid rgb(${rgb})` : "none", "important");
	}

	function clear() {
		const parents = new Set();
		for (const mark of document.querySelectorAll(`mark[${ATTR}]`)) {
			const parent = mark.parentNode;
			if (!parent) continue;
			parent.replaceChild(document.createTextNode(mark.textContent), mark);
			parents.add(parent);
		}
		for (const parent of parents) parent.normalize();
		marks = [];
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
		rgb = color;
		if (!query || !document.body) return 0;
		// Literal text, ignoring case, as the app's other views find it.
		const pattern = new RegExp(query.replace(/[\\^$.*+?()[\]{}|\/]/g, "\\$&"), "giu");
		const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
		const nodes = [];
		for (let node = walker.nextNode(); node; node = walker.nextNode()) {
			if (node.nodeValue && searchable(node)) nodes.push(node);
		}
		for (const node of nodes) {
			const text = node.nodeValue;
			const found = [];
			pattern.lastIndex = 0;
			for (let m = pattern.exec(text); m; m = pattern.exec(text)) {
				found.push([m.index, m.index + m[0].length]);
			}
			if (!found.length) continue;
			const fragment = document.createDocumentFragment();
			let at = 0;
			for (const [start, end] of found) {
				if (start > at) fragment.appendChild(document.createTextNode(text.slice(at, start)));
				const mark = document.createElement("mark");
				mark.setAttribute(ATTR, "");
				mark.textContent = text.slice(start, end);
				paint(mark, false);
				fragment.appendChild(mark);
				marks.push(mark);
				at = end;
			}
			if (at < text.length) fragment.appendChild(document.createTextNode(text.slice(at)));
			node.parentNode.replaceChild(fragment, node);
		}
		go(0);
		return marks.length;
	}

	function go(index) {
		if (current >= 0 && marks[current]) paint(marks[current], false);
		current = index >= 0 && index < marks.length ? index : -1;
		const mark = marks[current];
		// No such mark in the page now (it navigated or redrew): -1.
		if (!mark || !mark.isConnected) return -1;
		paint(mark, true);
		mark.scrollIntoView({ block: "center", inline: "nearest" });
		return current;
	}

	window.__gentleFind = { find, go, clear };
})();
