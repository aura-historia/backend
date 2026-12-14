//! How a crawl judges the redirects it follows: by their own URL shape, by what their target
//! led the crawl to (`docs/crawler/scheduling-and-retries.md#unproductive-url-shapes`).

use spider::CaseInsensitiveString;
use std::collections::HashMap;
use std::sync::PoisonError;
use url::Url;

use super::{FoundLinks, JudgedPage, MAX_FOUND_LINKS, Remembered};
use crate::spider::discovery::url_shape::url_shape;
use crate::spider::utils::url::CrawledUrl;

/// Most distinct URLs that redirect to one page whose redirects the crawl judges: a shop
/// spells one page under a few sort and page-size variants, but one that turns the crawler away
/// to its home, login or block page redirects every URL there, and those redirects say nothing
/// of the pages their URLs name.
const MAX_REDIRECTS_TO_ONE_PAGE: usize = 100;

/// A followed redirect the crawl judges under its own shape by what its target led to
/// ([`FoundLinks::judge_redirect`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct JudgedRedirect {
    /// The redirecting URL, as a judged page that has yet to learn whether it was productive.
    page: JudgedPage,
    /// The page the redirect, or the chain it starts, ends on.
    target: CaseInsensitiveString,
    /// Whether that page has the redirecting URL's own shape: the redirect leads to a page the
    /// crawl judges itself.
    ends_on_own_shape: bool,
    led_to: RedirectLead,
}

/// What a followed redirect led the crawl to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirectLead {
    /// A page the crawl had found before, linked or delivered: the redirect led it nowhere new.
    FoundPage,
    /// A page the crawl has yet to deliver.
    Awaited,
    /// The page at this place among the judged pages: the redirect is judged however the crawl
    /// finally judges that page, which a later link of the page, such as a redirect it links to
    /// a new product page, can still credit.
    JudgedPage(usize),
    /// A page the crawl delivered without judging it, such as an error.
    UnjudgedPage,
}

/// The followed redirects a crawl judges, and the targets they wait for.
#[derive(Debug, Default)]
pub(super) struct JudgedRedirects {
    judged: Vec<JudgedRedirect>,
    /// The targets the crawl has yet to deliver, each with the places of the redirects that led
    /// to it among the judged ones.
    awaiting: HashMap<CaseInsensitiveString, Vec<usize>>,
    /// How many followed redirects led to each target, judged or not.
    redirects_to: HashMap<CaseInsensitiveString, usize>,
}

impl JudgedRedirects {
    /// Starts judging the redirecting URL `page` and returns its place, unless the crawl judges
    /// as many redirects as it remembers links.
    fn open(&mut self, page: JudgedPage) -> Option<usize> {
        if self.judged.len() >= MAX_FOUND_LINKS {
            return None;
        }
        self.judged.push(JudgedRedirect {
            page,
            target: CaseInsensitiveString::default(),
            ends_on_own_shape: false,
            led_to: RedirectLead::Awaited,
        });
        Some(self.judged.len() - 1)
    }

    /// Counts a followed redirect to `target`, and has the `redirects` end on it.
    fn redirect_to(&mut self, target: &Url, redirects: &[usize]) {
        let shape = url_shape(target);
        let target = CaseInsensitiveString::from(target.as_str());
        for &redirect in redirects {
            if let Some(redirect) = self.judged.get_mut(redirect) {
                redirect.target = target.clone();
                redirect.ends_on_own_shape = redirect.page.shape == shape;
            }
        }
        if self.redirects_to.len() < MAX_FOUND_LINKS || self.redirects_to.contains_key(&target) {
            *self.redirects_to.entry(target).or_default() += 1;
        }
    }

    /// Whether more URLs than a shop spells one page under redirect to `target`
    /// ([`MAX_REDIRECTS_TO_ONE_PAGE`]).
    fn turns_away(&self, target: &CaseInsensitiveString) -> bool {
        self.redirects_to
            .get(target)
            .is_some_and(|redirects| *redirects > MAX_REDIRECTS_TO_ONE_PAGE)
    }

    /// The places of the redirects that wait for `target`, which no longer waits for them.
    fn take_awaiting(&mut self, target: &str) -> Vec<usize> {
        self.awaiting
            .remove(&CaseInsensitiveString::from(target))
            .unwrap_or_default()
    }

    /// Lets the `redirects` wait for `target`, as many targets as the crawl remembers links.
    fn wait_for(&mut self, target: &str, redirects: Vec<usize>) {
        let target = CaseInsensitiveString::from(target);
        if self.awaiting.len() < MAX_FOUND_LINKS || self.awaiting.contains_key(&target) {
            self.awaiting.entry(target).or_default().extend(redirects);
        }
    }

    /// Records that the `redirects` led to `led_to`.
    fn lead(&mut self, redirects: &[usize], led_to: RedirectLead) {
        for &redirect in redirects {
            if let Some(redirect) = self.judged.get_mut(redirect) {
                redirect.led_to = led_to;
            }
        }
    }

    /// The redirects judged by what they led to, given the judged `pages`: those that led to a
    /// page the crawl has yet to deliver or did not judge, or that [turns the crawler
    /// away](Self::turns_away), are not judged.
    pub(super) fn judged_pages<'a>(
        &'a self,
        pages: &'a [Option<JudgedPage>],
    ) -> impl Iterator<Item = JudgedPage> + 'a {
        self.judged.iter().filter_map(|redirect| {
            if redirect.ends_on_own_shape || self.turns_away(&redirect.target) {
                return None;
            }
            let productive = match redirect.led_to {
                RedirectLead::FoundPage => false,
                RedirectLead::JudgedPage(page) => pages.get(page)?.as_ref()?.productive,
                RedirectLead::Awaited | RedirectLead::UnjudgedPage => return None,
            };
            Some(JudgedPage {
                productive,
                ..redirect.page.clone()
            })
        })
    }
}

impl FoundLinks {
    /// Lets the redirects that waited on the page fetched as `page_url` be judged as the page at
    /// `judged_page` is, or not at all when the crawl did not judge the page. A page that
    /// redirects passes them on to its own target instead ([`Self::judge_redirect`]).
    pub(super) fn settle_redirects_to(&self, page_url: &Url, judged_page: Option<usize>) {
        let mut redirects = self
            .redirects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let waiting = redirects.take_awaiting(page_url.as_str());
        let led_to = judged_page.map_or(RedirectLead::UnjudgedPage, RedirectLead::JudgedPage);
        redirects.lead(&waiting, led_to);
    }

    /// The redirect target `resolved` as Spider requests it, when Spider follows it.
    pub(in crate::spider::discovery) fn redirect_target(
        &self,
        resolved: Url,
    ) -> Option<CrawledUrl> {
        self.rules.followed(resolved)
    }

    /// Records a followed redirect target of the page fetched as `page_url` as a found link, so a
    /// crawl that ends before fetching it carries it over. A redirect is no page of its own: its
    /// target counts as a link of the judged page that linked the redirect.
    pub(in crate::spider::discovery) fn record_redirect_target(
        &self,
        page_url: &str,
        target: &CrawledUrl,
    ) {
        self.inherit_demotion(page_url, target);
        self.tally_redirect_target(target.as_url());
        let linked_on = self
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .found_on(page_url);
        let remembered = self.remember([target.as_url().as_str().to_string()], linked_on);
        // A redirect followed after the crawl stopped recording, from a sitemap seed, leaves the
        // page that linked it judged by its own links.
        if let Some(linked_on) = linked_on
            && !remembered.recording_stopped
        {
            self.close_judgement(linked_on, &remembered);
        }
        self.judge_redirect(page_url, target, &remembered);
    }

    /// Judges the URL `page_url`, which redirects to `target`, and the redirects that waited on
    /// it, by what `target` leads to: a shop can link the same page under endlessly many URLs that
    /// redirect to it, such as its sort variants, and only their own shape lets the crawl tell
    /// them apart. As a page is credited only for a product page it found first, a redirect is
    /// credited only for a target it led the crawl to first: a page the crawl had already found
    /// or delivered is unproductive, and a page the redirect found first waits until the crawl
    /// delivers it ([`Self::settle_redirects_to`]), then is judged however the crawl finally
    /// judges it. A redirect to a product page is not judged.
    fn judge_redirect(&self, page_url: &str, target: &CrawledUrl, remembered: &Remembered) {
        let Ok(redirecting) = Url::parse(page_url) else {
            return;
        };
        let target = target.as_url();
        // A redirect to a product page stands for that one product, as an alias the shop links
        // it under: the page that linked the alias is credited for it instead.
        let to_product = self.order.takes_product(target);
        let led_to = if to_product || remembered.uncounted {
            None
        } else if remembered.first_found.is_empty()
            || self
                .delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&CaseInsensitiveString::from(target.as_str()))
        {
            Some(RedirectLead::FoundPage)
        } else {
            Some(RedirectLead::Awaited)
        };
        // A redirect to a page of its own shape, such as its spelling with a trailing slash, is
        // that page, which the crawl judges itself.
        let unjudged = (self.judges_url(&redirecting)
            && !to_product
            && url_shape(&redirecting) != url_shape(target))
        .then(|| self.unjudged_page(&redirecting));
        let mut redirects = self
            .redirects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut leading = redirects.take_awaiting(redirecting.as_str());
        if remembered.recording_stopped {
            return;
        }
        leading.extend(unjudged.and_then(|page| redirects.open(page)));
        redirects.redirect_to(target, &leading);
        match led_to {
            Some(RedirectLead::Awaited) => redirects.wait_for(target.as_str(), leading),
            Some(led_to) => redirects.lead(&leading, led_to),
            None => redirects.lead(&leading, RedirectLead::UnjudgedPage),
        }
    }

    /// Marks the redirect `target` of a URL the crawl visits from the URLs of unproductive shapes
    /// as one of them: Spider fetches the target in the same batch, and the page it answers with
    /// is the one the crawl visited from those URLs.
    fn inherit_demotion(&self, page_url: &str, target: &CrawledUrl) {
        let mut demoted = self
            .demoted_seeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if demoted.len() < MAX_FOUND_LINKS
            && demoted.contains(&CaseInsensitiveString::from(page_url))
        {
            demoted.insert(CaseInsensitiveString::from(target.as_url().as_str()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::discovery::frontier::test_support::*;
    use crate::spider::discovery::frontier::{FrontierSeeds, MAX_SEED_URLS};

    /// A shop that links its products through short URLs that redirect to the product page.
    #[test]
    fn should_credit_the_page_that_linked_a_redirect_to_a_new_product_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/list/page-2/",
            200,
            b"",
            &page_links(&["/p/7", "/product/stored-1/"]),
        );
        found.record("https://shop.example/p/7", 301, b"", &[]);
        let target = found.redirect_target(url("/product/new-7/")).unwrap();
        found.record_redirect_target("https://shop.example/p/7", &target);

        assert_eq!(judged_shapes(&found), [("/list/{x}/".to_owned(), 1, 1)]);
    }

    /// Records the page fetched as `page` redirecting to `target`, as the relay does.
    fn follow_redirect(found: &FoundLinks, page: &str, target: &str) {
        let page = format!("https://shop.example{page}");
        found.record_delivered(&page);
        found.record(&page, 302, b"", &[]);
        let target = found.redirect_target(url(target)).unwrap();
        found.record_redirect_target(&page, &target);
    }

    /// antiquariatkurz.de: every sort and page-size variant of a keyword page redirects to the
    /// keyword page, which the crawl already visited.
    #[test]
    fn should_judge_a_redirect_to_a_page_the_crawl_delivered_by_its_own_shape_as_unproductive() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record_delivered("https://shop.example/keyword/1/");
        found.record(
            "https://shop.example/keyword/1/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/keyword/1/?sort=year"]),
        );
        follow_redirect(&found, "/keyword/1/?sort=year", "/keyword/1/");

        assert_eq!(
            judged_shapes(&found),
            [
                ("/keyword/{n}/".to_owned(), 1, 0),
                ("/keyword/{n}/?sort".to_owned(), 1, 0)
            ]
        );
    }

    /// A shop that links its listing pages through URLs of an older scheme, which redirect to
    /// them: a redirect leads to what its target leads to.
    #[test]
    fn should_judge_a_redirect_as_the_page_it_leads_to_once_the_crawl_delivers_that_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        follow_redirect(&found, "/index.php?cat=2", "/category/2/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 2, 1),
                ("/index.php/?cat".to_owned(), 2, 1)
            ]
        );
    }

    /// A listing page the crawl credits only once a short URL it links redirects to a new
    /// product page credits the redirect that led to it too.
    #[test]
    fn should_judge_a_redirect_by_its_target_as_the_crawl_finally_judges_the_target() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/p/7", "/product/stored-1/"]),
        );
        follow_redirect(&found, "/p/7", "/product/new-7/");

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 1, 1),
                ("/index.php/?cat".to_owned(), 1, 1)
            ]
        );
    }

    /// As a page is credited only for a product page it found first, only the redirect that led
    /// the crawl to a page first is judged by it: the others led to a page already found.
    #[test]
    fn should_judge_only_the_redirect_that_found_its_target_first_by_the_target() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        follow_redirect(&found, "/cat.php?id=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/cat.php/?id".to_owned(), 1, 0),
                ("/category/{n}/".to_owned(), 1, 1),
                ("/index.php/?cat".to_owned(), 1, 1)
            ]
        );
    }

    /// A shop that answers a listing page's spelling without its trailing slash with a redirect
    /// to the slashed one: the redirect is the page itself, under the same shape, and judging
    /// it too would count the page twice or as unproductive.
    #[test]
    fn should_not_judge_a_redirect_to_a_page_of_its_own_shape() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/category/1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            200,
            b"",
            &page_links(&["/product/new-2/"]),
        );
        follow_redirect(&found, "/category/2", "/category/2/");

        assert_eq!(judged_shapes(&found), [("/category/{n}/".to_owned(), 2, 2)]);
    }

    /// A shop that turns the crawler away by redirecting every URL to its home page: the
    /// redirects say nothing of the pages their URLs name, and judged they would demote the
    /// shop's listing pages.
    #[test]
    fn should_not_judge_the_redirects_to_a_page_more_urls_redirect_to_than_a_shop_spells_one_page()
    {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record_delivered("https://shop.example/");
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        for index in 1..=MAX_REDIRECTS_TO_ONE_PAGE {
            follow_redirect(&found, &format!("/category/{index}/?page=2"), "/");
        }
        let pages = u32::try_from(MAX_REDIRECTS_TO_ONE_PAGE).unwrap();
        assert_eq!(
            judged_shapes(&found),
            [
                ("/".to_owned(), 1, 0),
                ("/category/{n}/?page".to_owned(), pages, 0)
            ],
            "a shop may spell one page under as many URLs"
        );

        follow_redirect(&found, "/category/0/?page=2", "/");

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A shop that links its products through aliases that redirect to the product page: an
    /// alias stands for one product, which in a grown catalogue is nearly always stored, so
    /// judging the aliases would demote the ones that lead to its new products too.
    #[test]
    fn should_not_judge_a_redirect_to_a_product_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        let aliases: Vec<String> = (1..=60).map(|id| format!("/item.php?id={id}")).collect();
        let links: Vec<&str> = aliases.iter().map(String::as_str).collect();
        found.record("https://shop.example/list/", 200, b"", &page_links(&links));
        for alias in &aliases {
            follow_redirect(&found, alias, "/product/stored-1/");
        }

        assert_eq!(judged_shapes(&found), [("/list/".to_owned(), 1, 0)]);
    }

    /// A chain that ends on a page of the first URL's own shape, such as a consent page that
    /// returns to the URL that redirected to it, leads to that page, which the crawl judges
    /// itself.
    #[test]
    fn should_not_judge_a_redirect_whose_chain_ends_on_a_page_of_its_own_shape() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/category/1", "/category.php?id=1");
        follow_redirect(&found, "/category.php?id=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category.php/?id".to_owned(), 1, 1),
                ("/category/{n}/".to_owned(), 1, 1)
            ]
        );
    }

    #[test]
    fn should_judge_each_redirect_of_a_chain_as_the_page_it_ends_on() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/old/1", "/older/1");
        follow_redirect(&found, "/older/1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 1, 1),
                ("/old/{n}/".to_owned(), 1, 1),
                ("/older/{n}/".to_owned(), 1, 1)
            ]
        );
    }

    /// A redirect the crawl ended before following, or whose target answered with an error,
    /// led nowhere the crawl could tell.
    #[test]
    fn should_not_judge_a_redirect_whose_target_the_crawl_did_not_judge() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/old/1", "/category/1/");
        follow_redirect(&found, "/old/2", "/category/2/");
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            404,
            b"",
            &page_links(&["/product/new-2/"]),
        );

        assert_eq!(judged_shapes(&found), []);
    }

    /// antiquariatkurz.de: a continuation whose unproductive tier holds the sort variants of
    /// keyword pages, which redirect to the keyword pages, confirms their shape from the
    /// redirects it visits from the tier and leaves only unproductive URLs.
    #[test]
    fn should_confirm_a_demoted_shape_from_the_redirects_the_crawl_visits_from_its_tier() {
        let order = || order_demoting(&["/keyword/{n}/?sort"]);
        let tier: Vec<String> = (1..=70)
            .map(|keyword| url(&format!("/keyword/{keyword}/?sort=year")).to_string())
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        let products = |link: &CaseInsensitiveString| link.inner().contains("/product/");
        let batch = found.next_batch(&carried, products, 60);
        assert_eq!(batch.len(), 60);
        for variant in &batch {
            let variant = Url::parse(variant).unwrap();
            let keyword = variant.path();
            let query = variant.query().unwrap();
            follow_redirect(&found, &format!("{keyword}?{query}"), keyword);
            let keyword = url(keyword).to_string();
            found.record_delivered(&keyword);
            found.record(&keyword, 200, b"", &page_links(&["/product/stored-1/"]));
        }

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.unproductive, 10, "{discovery:?}");
        assert!(discovery.left_only_unproductive_urls(), "{discovery:?}");
    }

    /// A sitemap seed the crawl visits after it stopped recording redirects: the page that linked
    /// the seed was judged by its own links, which a redirect it does not record cannot change.
    #[test]
    fn should_keep_the_judgement_of_a_page_whose_link_redirected_after_the_crawl_stopped_recording()
    {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/old-1/"]),
        );
        found.stop_recording();
        let target = found
            .redirect_target(url("/product/new-1/"))
            .expect("Spider follows the target");
        found.record_redirect_target("https://shop.example/old-1/", &target);

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A redirect is no page of its own: a target beyond what the crawl counts may be a new
    /// product page of the page that linked the redirect, which is not judged then.
    #[test]
    fn should_judge_no_page_whose_redirect_led_beyond_what_the_crawl_counts() {
        let found = judging_found_links(2);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/old-1/"]),
        );
        found.record(
            "https://shop.example/other/",
            200,
            b"",
            &page_links(&["/a-1/", "/b-1/"]),
        );
        let target = found
            .redirect_target(url("/product/new-1/"))
            .expect("Spider follows the target");
        found.record_redirect_target("https://shop.example/old-1/", &target);

        assert_eq!(
            judged_shapes(&found),
            [("/other/".to_owned(), 1, 0)],
            "the root's redirect led to a product page the crawl could not count"
        );
    }
}
