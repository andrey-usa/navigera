"""IMD Explorer panel (2026-12-25): 12 public pages, 22 records, 71 fields.
Page list, field definitions and answer key as published at
https://explorer.imd.fun/jobs/14ac2db3-5601-407e-a7de-0a1d047bcd42
(section 3.2). The key is used only for scoring / field-presence checks,
never sent to a model."""

PAGES = [
    {
        "name": "books-home",
        "url": "https://books.toscrape.com/",
        "task": "the first two books in default rendered order",
        "fields": ["visible title (preserve any ellipsis exactly)", "GBP price", "star rating count"],
        "records": [["A Light in the ...", "51.77", "3"], ["Tipping the Velvet", "53.74", "1"]],
    },
    {
        "name": "soumission",
        "url": "https://books.toscrape.com/catalogue/soumission_998/index.html",
        "task": "the single product on the page",
        "fields": ["heading", "UPC", "GBP price incl. tax", "stock count"],
        "records": [["Soumission", "6957f44c3847a760", "50.10", "20"]],
    },
    {
        "name": "books-page3",
        "url": "https://books.toscrape.com/catalogue/page-3.html",
        "task": "the first two books in default rendered order",
        "fields": ["visible title (preserve any ellipsis exactly)", "GBP price", "star rating count"],
        "records": [["Slow States of Collapse: ...", "57.31", "3"], ["Reasons to Stay Alive", "26.41", "2"]],
    },
    {
        "name": "quotes-home",
        "url": "https://quotes.toscrape.com/",
        "task": "the first two quotes in default rendered order; for each quote use only its tags",
        "fields": ["first tag", "last tag", "tag count"],
        "records": [["change", "world", "4"], ["abilities", "choices", "2"]],
    },
    {
        "name": "quotes-js",
        "url": "https://quotes.toscrape.com/js/page/2/",
        "task": "the first two quotes in default rendered order; for each quote use only its tags",
        "fields": ["first tag", "last tag", "tag count"],
        "records": [["friends", "sisters", "6"], ["courage", "friends", "2"]],
    },
    {
        "name": "countries",
        "url": "https://www.scrapethissite.com/pages/simple/",
        "task": "the first two countries in default rendered order",
        "fields": ["country", "capital", "population", "area km2"],
        "records": [["Andorra", "Andorra la Vella", "84000", "468.0"],
                    ["United Arab Emirates", "Abu Dhabi", "4975593", "82880.0"]],
    },
    {
        "name": "hockey",
        "url": "https://www.scrapethissite.com/pages/forms/",
        "task": "the first two table rows in default rendered order",
        "fields": ["team", "year", "wins", "losses"],
        "records": [["Boston Bruins", "1990", "44", "24"], ["Buffalo Sabres", "1990", "31", "30"]],
    },
    {
        "name": "laptops",
        "url": "https://webscraper.io/test-sites/e-commerce/static/computers/laptops",
        "task": "the first two products in default rendered order",
        "fields": ["visible title", "dollar price", "review count"],
        "records": [["Packard 255 G2", "416.99", "2"], ["Aspire E1-510", "306.99", "2"]],
    },
    {
        "name": "tablets-js",
        "url": "https://webscraper.io/test-sites/e-commerce/ajax/computers/tablets",
        "task": "the first two products in default rendered order",
        "fields": ["visible title", "dollar price", "review count"],
        "records": [["Lenovo IdeaTab", "69.99", "12"], ["IdeaTab A3500L", "88.99", "5"]],
    },
    {
        "name": "uk-holidays",
        "url": "https://www.gov.uk/bank-holidays",
        "task": "England and Wales bank holidays in 2026: the first two in ascending calendar order across all 2026 tables on the page (upcoming and past)",
        "fields": ["date (ISO YYYY-MM-DD)", "title", "weekday"],
        "records": [["2026-01-01", "New Year’s Day", "Thursday"], ["2026-04-03", "Good Friday", "Friday"]],
    },
    {
        "name": "http-codes",
        "url": "https://www.iana.org/assignments/http-status-codes/http-status-codes.xhtml",
        "task": "the first two individual 4xx status codes in table order, skipping ranges",
        "fields": ["code", "description", "first RFC number"],
        "records": [["400", "Bad Request", "9110"], ["401", "Unauthorized", "9110"]],
    },
    {
        "name": "rfc8259",
        "url": "https://www.rfc-editor.org/info/rfc8259",
        "task": "the single RFC document on the page",
        "fields": ["document title", "month (YYYY-MM)", "status (uppercase)"],
        "records": [["The JavaScript Object Notation (JSON) Data Interchange Format", "2017-12", "INTERNET STANDARD"]],
    },
]
