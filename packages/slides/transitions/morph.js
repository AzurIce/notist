export default function morph({ oldPage, nextPage, direction, layer, play, helpers }) {
  // The opaque outgoing page backs the entire dissolve, including moving
  // elements. Only the incoming page changes opacity.
  play(nextPage, { opacity: [0, 1], zIndex: [1, 1] });

  const from = helpers.morphTargets(oldPage);
  const to = helpers.morphTargets(nextPage);
  const segmenter =
    typeof Intl.Segmenter === "function"
      ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
      : null;

  // Bound both the quadratic alignment table and the number of live glyph nodes.
  let budget = 4096;

  for (const [key, sources] of from) {
    const destinations = to.get(key);
    if (!destinations || (sources.length > 1 && destinations.length > 1)) {
      continue;
    }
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
