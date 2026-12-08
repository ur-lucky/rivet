--!strict
-- Rivet 0.2.0 configuration types for standalone Luau editors.
type Id = string | number
type ByKey<T> = { [string]: T }
type Translation = { name: string?, description: string?, icon: string? }
type Product = {
    name: string?, description: string?, icon: string?, movedFrom: string?,
    translations: ByKey<Translation>?,
    price: number?, onSale: boolean?, managedPricing: boolean?, retired: boolean?,
}
type Pass = {
    name: string?, description: string?, icon: string?, movedFrom: string?,
    translations: ByKey<Translation>?,
    price: number?, onSale: boolean?, managedPricing: boolean?, trials: boolean?,
}
type Badge = {
    name: string?, description: string?, icon: string?, movedFrom: string?,
    translations: ByKey<Translation>?,
    enabled: boolean?,
}
type Place = {
    placeId: Id?, file: string?, name: string?, description: string?, serverSize: number?,
    icon: string?, gallery: {{ file: string, altText: string? }}?,
}
type Link = { title: string, uri: string }
type Listing = {
    name: string?, description: string?, titlePrefix: string?, genre: string?, subgenre: string?,
    socialLinks: {
        facebook: Link?, twitter: Link?, youtube: Link?, twitch: Link?,
        discord: Link?, robloxGroup: Link?, guilded: Link?,
    }?,
    translations: ByKey<Translation>?,
    homeThumbnails: { {file: string} | {videoAssetId: Id} }?,
}
type Settings = {
    devices: {"desktop" | "mobile" | "tablet" | "console" | "vr"}?,
    voiceChat: boolean?, privateServerPrice: number?, serverSize: number?, restartAfterPublish: boolean?,
}
type Resources = {
    universeId: Id?, startPlace: string?, places: ByKey<Place>?,
    products: ByKey<Product>?, gamePasses: ByKey<Pass>?, badges: ByKey<Badge>?,
    subscriptions: ByKey<string>?, listing: Listing?, settings: Settings?,
    codegen: {path: string}?,
    state: {backend: ("local" | "s3" | "gist")?, gistId: string?, bucket: string?, prefix: string?, region: string?, endpoint: string?}?,
    backup: {beforePublish: boolean?, directory: string?}?,
}
export type Config = {
    universeId: Id?, startPlace: string?, places: ByKey<Place>?,
    products: ByKey<Product>?, gamePasses: ByKey<Pass>?, badges: ByKey<Badge>?,
    subscriptions: ByKey<string>?, listing: Listing?, settings: Settings?,
    codegen: {path: string}?,
    state: {backend: ("local" | "s3" | "gist")?, gistId: string?, bucket: string?, prefix: string?, region: string?, endpoint: string?}?,
    backup: {beforePublish: boolean?, directory: string?}?,
    schemaVersion: number?, include: {string}?, environments: ByKey<Resources>?,
}
local config: Config = {}
return config
