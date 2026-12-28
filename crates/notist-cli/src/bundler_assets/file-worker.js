// Chromium rejects blob: module workers from file: documents. Preserve module
// semantics by using the same self-contained bootstrap as a data URL.
class Worker extends globalThis.Worker {
  constructor(url, options) {
    if (
      location.protocol === "file:" &&
      options?.type === "module" &&
      String(url).startsWith("blob:")
    ) {
      const request = new XMLHttpRequest();
      request.open("GET", url, false);
      request.send();
      url = "data:text/javascript," + encodeURIComponent(request.responseText);
    }
    super(url, options);
  }
}
