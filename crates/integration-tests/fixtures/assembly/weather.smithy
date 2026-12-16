$version: "2.0"
metadata references = [String, "String", example.types#City, example.weather#Forecast$city]
namespace example.weather
use example.types#City

structure Forecast {
    city: City
    station: example.types#Station
    summary: Summary
    temperature: Double
}
string Summary
