$version: "2.0"
metadata references = [String, "String", example.types#City, example.weather#Forecast$city]
metadata details = {a: "weather", z: [false, null, 42]}
metadata "\uE000" = true
metadata "😀" = false
namespace example.weather
use example.types#City

structure Forecast {
    station: example.types#Station
    city: City
    summary: Summary
    temperature: Double
    label: String
}
string Summary
string String
