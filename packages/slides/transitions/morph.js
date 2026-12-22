function canPair(sources, destinations) {
  return (
    sources.length > 0 &&
    destinations.length > 0 &&
    !(sources.length > 1 && destinations.length > 1)
  );
}

// Resolve participating `[data-match]` pairs top-down so an outer `[data-match]`
// container only suppresses descendant `[data-match]` targets when that outer
// key actually participates in this transition.
function resolveMorphPairs(from, to) {
  const remFrom = new Map();
  const remTo = new Map();
  for (const [key, list] of from) remFrom.set(key, list.slice());
  for (const [key, list] of to) remTo.set(key, list.slice());

  const pairs = new Map();

  const dropKeyOnly = (key) => {
    remFrom.delete(key);
    remTo.delete(key);
  };

  const commitKey = (key, sources, destinations) => {
    pairs.set(key, { sources, destinations });
    remFrom.delete(key);
    remTo.delete(key);
    for (const map of [remFrom, remTo]) {
      for (const [k, list] of map) {
        const kept = list.filter((t) => !(t.ancestorKeys || []).includes(key));
        if (kept.length === 0) map.delete(k);
        else if (kept.length !== list.length) map.set(k, kept);
      }
    }
  };

  while (remFrom.size > 0 && remTo.size > 0) {
    let progressed = false;

    for (const key of [...remFrom.keys()]) {
      if (!remTo.has(key)) {
        remFrom.delete(key);
        progressed = true;
      }
    }
    for (const key of [...remTo.keys()]) {
      if (!remFrom.has(key)) {
        remTo.delete(key);
        progressed = true;
      }
    }
    if (progressed) continue;

    const isRootKey = (key) => {
      const check = (t) =>
        (t.ancestorKeys || []).every((ak) => !remFrom.has(ak) && !remTo.has(ak));
      return remFrom.get(key).every(check) && remTo.get(key).every(check);
    };

    const rootKeys = [...remFrom.keys()].filter(isRootKey);
    if (rootKeys.length > 0) {
      for (const key of rootKeys) {
        const sources = remFrom.get(key);
        const destinations = remTo.get(key);
        if (canPair(sources, destinations)) {
          commitKey(key, sources, destinations);
        } else {
          dropKeyOnly(key);
        }
      }
      continue;
    }

    // Break any cross-nesting cycle deterministically (symmetric forward/backward).
    let picked = null;
    for (const key of remFrom.keys()) {
      if (canPair(remFrom.get(key), remTo.get(key)) && (!picked || key < picked)) {
        picked = key;
      }
    }
    if (!picked) break;
    commitKey(picked, remFrom.get(picked), remTo.get(picked));
  }

  return pairs;
}

export default function morph({ oldPage, nextPage, direction, layer, play, helpers }) {
  // The opaque outgoing page backs the entire dissolve, including moving
  // elements. Only the incoming page changes opacity.
  play(nextPage, { opacity: [0, 1], zIndex: [1, 1] });

  const from = helpers.morphTargets(oldPage, { includeNested: true });
  const to = helpers.morphTargets(nextPage, { includeNested: true });
  const pairs = resolveMorphPairs(from, to);
  const segmenter =
    typeof Intl.Segmenter === "function"
      ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
      : null;

  // Bound both the quadratic alignment table and the number of live glyph nodes.
  let budget = 4096;

  for (const [, { sources, destinations }] of pairs) {
    const group = [...sources, ...destinations];

    if (group.every(({ el }) => helpers.isTextMorphTarget(el))) {
      const backward = direction < 0;
      const merging = sources.length > 1 || (destinations.length === 1 && backward);
      const [single] = merging ? destinations : sources;
      const branches = merging ? sources : destinations;
      const cost = branches.reduce(
        (n, b) => n + b.el.textContent.length + single.el.textContent.length,
        0,
      );
      if (!segmenter || cost > budget) continue;
      budget -= cost;
      const ok = helpers.textMorph({
        layer,
        single,
        branches,
        merging,
        singlePage: merging ? nextPage : oldPage,
        branchPage: merging ? oldPage : nextPage,
        play,
        segmenter,
      });
      if (ok) {
        for (const { el } of group) play(el, { opacity: [0, 0] });
      }
      continue;
    }

    if (helpers.boxMorph({ layer, sources, destinations, play })) {
      for (const { el } of group) play(el, { opacity: [0, 0] });
    }
  }

  if (layer.childNodes.length > 0) {
    layer.classList.add("morph-layer");
  }
}
