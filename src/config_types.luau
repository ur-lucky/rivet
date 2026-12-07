--!strict
type Id = string | number
type ByKey<T> = { [string]: T }
type Translation = { name: string?, description: string?, icon: string? }
type CatalogItem = {
    name: string?, description: string?, price: number?, onSale: boolean?, enabled: boolean?,
    managedPricing: boolean?, trials: boolean?, retired: boolean?, icon: string?,
    movedFrom: string?, translations: ByKey<Translation>?,
}
type Place = {
    placeId: Id?, file: string?, name: string?, description: string?, serverSize: number?,
    icon: string?, gallery: {{ file: string, altText: string? }}?,
}
type Listing = {
    name: string?, description: string?, titlePrefix: string?, genre: string?, subgenre: string?,
    socialLinks: ByKey<{title: string, uri: string}>?, translations: ByKey<Translation>?,
    homeThumbnails: { {file: string} | {videoAssetId: Id} }?,
}
type Settings = {
    devices: {"desktop" | "mobile" | "tablet" | "console" | "vr"}?,
    voiceChat: boolean?, privateServerPrice: number?, serverSize: number?, restartAfterPublish: boolean?,
}
type Resources = {
    universeId: Id?, startPlace: string?, places: ByKey<Place>?,
    products: ByKey<CatalogItem>?, gamePasses: ByKey<CatalogItem>?, badges: ByKey<CatalogItem>?,
    subscriptions: ByKey<string>?, listing: Listing?, settings: Settings?,
    codegen: { path: string }?, state: {bucket: string, prefix: string?, region: string?, endpoint: string?}?,
}
type Config = Resources & { schemaVersion: number, include: {string}?, environments: ByKey<Resources> }
