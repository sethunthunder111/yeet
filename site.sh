#!/bin/sh
# The website shows the app's own window. Run this after changing desktop/ui, so docs/app stays the same.
cd "$(dirname "$0")" || exit 1
cp desktop/ui/app.js docs/app/
sed 's#url(archivo.woff2)#url(../archivo.woff2)#' desktop/ui/app.css > docs/app/app.css
sed -e 's#<title>Yeet</title>#<title>Yeet, running on made-up data</title>\n<meta name="robots" content="noindex">#' \
    -e 's#<link rel="stylesheet" href="app.css">#&\n<link rel="stylesheet" href="demo.css">#' \
    -e 's#<script src="app.js"></script>#<script src="demo.js"></script>\n&#' desktop/ui/index.html > docs/app/index.html
