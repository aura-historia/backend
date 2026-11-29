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

    /// Pairs each type's value with its value in `other`.
    pub fn zip<U>(self, other: ByListingSourceType<U>) -> ByListingSourceType<(T, U)> {
        ByListingSourceType {
            dealer: (self.dealer, other.dealer),
            auction_house: (self.auction_house, other.auction_house),
            marketplace: (self.marketplace, other.marketplace),
            auction_platform: (self.auction_platform, other.auction_platform),
        }
    }

    pub fn map<U>(self, mut map: impl FnMut(T) -> U) -> ByListingSourceType<U> {
        ByListingSourceType {
            dealer: map(self.dealer),
            auction_house: map(self.auction_house),
            marketplace: map(self.marketplace),
            auction_platform: map(self.auction_platform),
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

    #[test]
    fn should_pair_and_transform_the_values_of_each_type() {
        let counts = ByListingSourceType {
            dealer: 1,
            auction_house: 2,
            marketplace: 3,
            auction_platform: 4,
        };

        assert_eq!(
            ByListingSourceType {
                dealer: 11,
                auction_house: 22,
                marketplace: 33,
                auction_platform: 44,
            },
            counts
                .zip(counts.map(|count| count * 10))
                .map(|(one, ten)| one + ten)
        );
    }
}
