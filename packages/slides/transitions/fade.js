export default function fade({ nextPage, play }) {
  play(nextPage, { opacity: [0, 1], zIndex: [1, 1] });
}
