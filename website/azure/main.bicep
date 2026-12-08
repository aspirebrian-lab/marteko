// The site of Marteko, on the free plan of Azure Static Web Apps: HTTPS and an address are in it.
// `live.cmd` uses this file. It has no server, no database and no storage, so nothing that costs money.

@description('The name in the Azure portal. Visitors do not see it.')
param name string = 'marteko-site'

@description('Where Azure keeps the settings. The files are close to every visitor.')
@allowed(['westeurope', 'eastus2', 'centralus', 'westus2', 'eastasia'])
param location string = 'westeurope'

resource site 'Microsoft.Web/staticSites@2024-04-01' = {
  name: name
  location: location
  sku: {
    name: 'Free'
    tier: 'Free'
  }
  properties: {
    // The files come from live.cmd, not from GitHub, so there are no copies for pull requests.
    stagingEnvironmentPolicy: 'Disabled'
  }
}

output address string = 'https://${site.properties.defaultHostname}'
