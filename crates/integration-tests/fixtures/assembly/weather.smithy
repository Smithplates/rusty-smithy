$version: "2.0"
namespace example.weather
use example.types#City

structure Forecast {
    city: City
    station: example.types#Station
    summary: Summary
    temperature: Double
}
string Summary
