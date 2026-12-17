$version: "2.1"
metadata quoted=[#re"^\d+\"$" #b "\x89PNG\015\n\032\n" #hex "89 50 4e 47 0d 0A 1a 0a # png" #timestamp "2024-01-01T05:30:00.123999+05:30"]
metadata blocks=[#re """
  ^\d
  +$
  """ #b """
  é😀
  """ #hex """
  81 # array
  c1 fb
  """ #timestamp """
  1969-12-31T23:59:59.9999Z"""]
