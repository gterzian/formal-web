// A deferred classic script: it runs after the parse, once the document has
// no script-blocking style sheet.  Clearing the second image's `src` aborts
// that image's fetch, which releases the load event delay the fetch holds.
const clearedImage = document.getElementById("cleared");
clearedImage.removeAttribute("src");
