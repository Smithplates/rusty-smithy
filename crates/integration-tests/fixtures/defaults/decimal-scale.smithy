$version: "2.0"
namespace example

@default(1.0000000000000000001)
bigDecimal Amount

structure Payment {
    amount: Amount = 1.00000000000000000010
}
