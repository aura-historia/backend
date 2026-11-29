use listing_source_core::ListingSourceType;

/// One value per [`ListingSourceType`], so a breakdown always names every type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ByListingSourceType<T> {
    pub dealer: T,
    pub auction_house: T,
    pub marketplace: T,
    pub auction_platform: T,
}

impl<T> ByListingSourceType<T> {
    pub fn get_mut(&mut self, listing_source_type: ListingSourceType) -> &mut T {
        match listing_source_type {
            ListingSourceType::Dealer => &mut self.dealer,
            ListingSourceType::AuctionHouse => &mut self.auction_house,
            ListingSourceType::Marketplace => &mut self.marketplace,
            ListingSourceType::AuctionPlatform => &mut self.auction_platform,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strum::IntoEnumIterator;

    #[test]
    fn should_address_a_distinct_value_for_every_listing_source_type() {
        let mut breakdown = ByListingSourceType::<Vec<ListingSourceType>>::default();
        for listing_source_type in ListingSourceType::iter() {
            breakdown
                .get_mut(listing_source_type)
                .push(listing_source_type);
        }

        assert_eq!(
            ByListingSourceType {
                dealer: vec![ListingSourceType::Dealer],
                auction_house: vec![ListingSourceType::AuctionHouse],
                marketplace: vec![ListingSourceType::Marketplace],
                auction_platform: vec![ListingSourceType::AuctionPlatform],
            },
            breakdown
        );
    }
}
